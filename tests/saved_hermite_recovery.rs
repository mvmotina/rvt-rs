//! Two public Autodesk architectural samples guard ordinary geometry. The
//! generated graph tests the opt-in admission rule without a private RVT.
use rvt::research::native_parameters::ObjectGraph;
use serde_json::{Value, json};
use std::process::Command;

fn reference(index: Option<usize>) -> Value {
    json!({"pointer_token": index.map_or(0, |value| value + 1), "offset": 0})
}

fn face_fields(surface: usize, ring: usize) -> Value {
    json!({
        "m_pFirstLoop": reference(Some(ring)),
        "m_pSurf": reference(Some(surface)),
        "m_faceRegions": [],
        "m_faceFlags_v9": 0,
        "m_renderStyleId": 0,
    })
}

fn ring_fields(owner: usize, start: usize) -> Value {
    json!({
        "m_pFace": reference(Some(owner)),
        "m_next": reference(Some(start)),
        "m_nextLoop": reference(None),
        "m_open": false,
    })
}

fn edge_fields(
    owners: [Option<usize>; 2],
    successors: [Option<usize>; 2],
    samples: &[[[f64; 2]; 2]],
) -> Value {
    let point = |uv| json!({"uv": uv});
    json!({
        "m_pFace": owners.map(reference),
        "m_next": successors.map(reference),
        "m_firstAndLastEdgePnts": [point(samples[0]), point(*samples.last().unwrap())],
        "m_interiorEdgePnts": samples[1..samples.len() - 1].iter().copied().map(point).collect::<Vec<_>>(),
    })
}

fn single_sided(owner: usize, successor: usize, from: [f64; 2], to: [f64; 2]) -> Value {
    edge_fields(
        [Some(owner), None],
        [Some(successor), None],
        &[[from, [0., 0.]], [to, [0., 0.]]],
    )
}

fn object_graph(records: impl IntoIterator<Item = (&'static str, Value)>) -> ObjectGraph {
    let objects: Vec<_> = records
        .into_iter()
        .enumerate()
        .map(|(index, (class, fields))| {
            json!({
                "class_tag": 0, "class_name": class, "token": index + 1,
                "start": 0, "fields_end": 0, "fields": fields,
            })
        })
        .collect();
    serde_json::from_value(json!({"consumed_bytes": 0, "objects": objects, "edges": []}))
        .expect("generated face graph")
}

fn hermite_patch(origin: [f64; 3], du: [f64; 3], dv: [f64; 3]) -> Value {
    let nodes = [0., 1.]
        .into_iter()
        .flat_map(|v| {
            [0., 1.].map(move |u| {
                let point = std::array::from_fn::<_, 3, _>(|axis| {
                    origin[axis] + u * du[axis] + v * dv[axis]
                });
                json!({
                    "m_iPoint": point,
                    "m_iTangent": [du, dv],
                    "m_iMixedDer": [0., 0., 0.],
                })
            })
        })
        .collect::<Vec<_>>();
    json!({
        "m_uParams": [0.,1.], "m_vParams": [0.,1.],
        "m_periodic": [false,false], "m_orientFlag": true,
        "m_Envelope": {"m_corners":[[0.,0.],[1.,1.]]},
        "m_NodeArray": nodes,
    })
}

fn hermite_patch_graph(patches: Vec<([f64; 3], [f64; 3], [f64; 3], Vec<[f64; 2]>)>) -> ObjectGraph {
    let mut next = 1usize;
    let faces = patches
        .iter()
        .map(|(_, _, _, trim)| {
            let face = next;
            next += 3 + trim.len();
            face
        })
        .collect::<Vec<_>>();
    let mut records = vec![(
        "Geometry",
        json!({"m_pFaces": faces.iter().map(|face| reference(Some(*face))).collect::<Vec<_>>() }),
    )];
    for (face, (origin, du, dv, trim)) in faces.into_iter().zip(patches) {
        let surface = face + 1;
        let ring = face + 2;
        let first = face + 3;
        records.extend([
            ("Face", face_fields(surface, ring)),
            ("HermiteSurf", hermite_patch(origin, du, dv)),
            ("EdgeLoop", ring_fields(face, first)),
        ]);
        for (index, (&from, &to)) in trim
            .iter()
            .zip(trim.iter().cycle().skip(1))
            .take(trim.len())
            .enumerate()
        {
            let successor = if index + 1 == trim.len() {
                ring
            } else {
                first + index + 1
            };
            records.push(("Edge", single_sided(face, successor, from, to)));
        }
    }
    object_graph(records)
}

/// Six independently stored exact Hermite patches whose welded triangles make
/// a consistently wound unit cube. Optionally add a disconnected double-sided
/// triangle: its edges pair, but its component has zero volume. The graph
/// shares no edge objects, so body admission cannot rely on pointer identity.
fn closed_hermite_box(with_double_sheet: bool) -> ObjectGraph {
    let square = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let triangle = vec![[0., 0.], [1., 0.], [0., 1.]];
    let mut patches = vec![
        // origin, du, dv; cross(du, dv) points out of the cube.
        ([0., 0., 0.], [0., 1., 0.], [1., 0., 0.], square.clone()),
        ([0., 0., 1.], [1., 0., 0.], [0., 1., 0.], square.clone()),
        ([0., 0., 0.], [1., 0., 0.], [0., 0., 1.], square.clone()),
        ([0., 1., 0.], [0., 0., 1.], [1., 0., 0.], square.clone()),
        ([0., 0., 0.], [0., 0., 1.], [0., 1., 0.], square.clone()),
        ([1., 0., 0.], [0., 1., 0.], [0., 0., 1.], square),
    ];
    if with_double_sheet {
        patches.extend([
            // The same triangle after the 1e-6-foot weld, once each way
            // round. Before welding its reverse lies 0.4e-6 feet above it,
            // so original-coordinate volume must not qualify this sheet.
            ([0., 0., 2.], [1., 0., 0.], [0., 1., 0.], triangle.clone()),
            ([0., 0., 2. + 0.4e-6], [0., 1., 0.], [1., 0., 0.], triangle),
        ]);
    }
    hermite_patch_graph(patches)
}

/// One open exact surface plus a second patch only 0.4e-6 feet wide. The
/// latter's triangles collapse at the admission weld and must be removed from
/// the same primitives later emitted, not merely ignored by the gate.
fn exact_with_weld_degenerate_patch() -> ObjectGraph {
    let square = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    hermite_patch_graph(vec![
        ([0., 0., 0.], [1., 0., 0.], [0., 1., 0.], square.clone()),
        ([0., 0., 2.], [0.4e-6, 0., 0.], [0., 1., 0.], square),
    ])
}

fn hermite_perimeter_graph(gap: f64, returning_cubic: bool, with_exact_patch: bool) -> ObjectGraph {
    const FACE: usize = 1;
    const SURFACE: usize = 2;
    const RING: usize = 3;
    const FIRST: usize = 4;
    let v = if returning_cubic {
        vec![0., 0.5, 0.5 + gap, 1.]
    } else {
        vec![0., 1.]
    };
    let nodes: Vec<_> = v
        .iter()
        .flat_map(|&y| {
            [0., 1.].map(move |x| {
                let slope = if returning_cubic && y == 0.5 {
                    100.
                } else if returning_cubic && y == 0.5 + gap {
                    -100.
                } else {
                    0.
                };
                json!({
                    "m_iPoint": [x,y,0.],
                    "m_iTangent": [[1., 0., 0.], [0., 1., slope]],
                    "m_iMixedDer": [0., 0., 0.],
                })
            })
        })
        .collect();
    let exact_face = 9usize;
    let mut records = vec![
        (
            "Geometry",
            json!({"m_pFaces": if with_exact_patch { vec![reference(Some(FACE)), reference(Some(exact_face))] } else { vec![reference(Some(FACE))] }}),
        ),
        ("Face", face_fields(SURFACE, RING)),
        (
            "HermiteSurf",
            json!({
                "m_uParams": [0.,1.], "m_vParams": v, "m_periodic": [false,false],
                "m_orientFlag": true, "m_Envelope": {"m_corners":[[0.,0.],[1.,1.]]},
                "m_NodeArray": nodes,
            }),
        ),
        ("EdgeLoop", ring_fields(FACE, FIRST)),
        ("Edge", single_sided(FACE, FIRST + 1, [0., 0.], [1., 0.])),
        ("Edge", single_sided(FACE, FIRST + 2, [1., 0.], [1., 0.5])),
        (
            "Edge",
            single_sided(FACE, FIRST + 3, [1., 0.5 + gap], [1., 1.]),
        ),
        ("Edge", single_sided(FACE, FIRST + 4, [1., 1.], [0., 1.])),
        ("Edge", single_sided(FACE, RING, [0., 1.], [0., 0.])),
    ];
    if with_exact_patch {
        let surface = exact_face + 1;
        let ring = exact_face + 2;
        let first = exact_face + 3;
        records.extend([
            ("Face", face_fields(surface, ring)),
            (
                "HermiteSurf",
                hermite_patch([0., 0., 1.], [1., 0., 0.], [0., 1., 0.]),
            ),
            ("EdgeLoop", ring_fields(exact_face, first)),
            (
                "Edge",
                single_sided(exact_face, first + 1, [0., 0.], [1., 0.]),
            ),
            (
                "Edge",
                single_sided(exact_face, first + 2, [1., 0.], [1., 1.]),
            ),
            (
                "Edge",
                single_sided(exact_face, first + 3, [1., 1.], [0., 1.]),
            ),
            ("Edge", single_sided(exact_face, ring, [0., 1.], [0., 0.])),
        ]);
    }
    object_graph(records)
}

fn hermite_perimeter(gap: f64, returning_cubic: bool) -> ObjectGraph {
    hermite_perimeter_graph(gap, returning_cubic, false)
}

const RECOVERY: &str = "RVT_2085_HERMITE_RECOVERY";

#[test]
fn generated_hermite_graph_requires_perimeter_repair() {
    use rvt::research::native_saved_mesh::graphics;

    const CASE: &str = "RVT_TEST_GENERATED_HERMITE_RECOVERY";
    let Ok(case) = std::env::var(CASE) else {
        for case in [
            "off",
            "repaired",
            "exact",
            "exact_opt_in",
            "exact_degenerate_opt_in",
            "closed_exact_opt_in",
            "closed_plus_sheet_opt_in",
            "mixed",
            "mixed_opt_in",
            "wide",
            "overlap",
            "returning",
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "saved_hermite_recovery::generated_hermite_graph_requires_perimeter_repair",
                    "--exact",
                    "--nocapture",
                ])
                .env(CASE, case)
                .env_remove(RECOVERY)
                .env_remove("RVT_2085_EXACT_HERMITE_RECOVERY")
                .env_remove("RVT_2085_HERMITE_PERIMETER")
                .env_remove("RVT_2085_NARROW_TRIM_STRIP");
            if case != "off" {
                child.env(RECOVERY, "1");
            }
            if matches!(
                case,
                "exact_opt_in"
                    | "exact_degenerate_opt_in"
                    | "closed_exact_opt_in"
                    | "closed_plus_sheet_opt_in"
                    | "mixed_opt_in"
            ) {
                child.env("RVT_2085_EXACT_HERMITE_RECOVERY", "1");
            }
            let output = child.output().expect("run the generated graph test");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.contains("running 1 test"), "{stdout}");
            assert!(
                output.status.success(),
                "{case}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };

    let gap = match case.as_str() {
        "off" | "repaired" | "returning" | "mixed" | "mixed_opt_in" => 5e-7,
        "exact"
        | "exact_opt_in"
        | "exact_degenerate_opt_in"
        | "closed_exact_opt_in"
        | "closed_plus_sheet_opt_in" => 0.,
        "wide" => 2e-6,
        "overlap" => -5e-7,
        _ => panic!("unknown generated graph case"),
    };
    let graph = if case == "exact_degenerate_opt_in" {
        exact_with_weld_degenerate_patch()
    } else if matches!(case.as_str(), "mixed" | "mixed_opt_in") {
        hermite_perimeter_graph(gap, false, true)
    } else if matches!(
        case.as_str(),
        "closed_exact_opt_in" | "closed_plus_sheet_opt_in"
    ) {
        closed_hermite_box(case == "closed_plus_sheet_opt_in")
    } else {
        hermite_perimeter(gap, case == "returning")
    };
    let result = graphics(&graph);
    match case.as_str() {
        "repaired" => {
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert!(!result.has_exact_hermite_recovery);
            let [mesh] = result.primitives.as_slice() else {
                panic!("the repaired graph must draw one face");
            };
            let area: f64 = mesh
                .triangles
                .iter()
                .map(|t| {
                    let [a, b, c] = t.map(|i| mesh.vertices[i as usize]);
                    let twice = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
                    assert!(twice > 0., "inverted triangle");
                    twice * 0.5
                })
                .sum();
            assert!(
                (area - 1.).abs() < 1e-10,
                "repaired unit square has area {area}"
            );
        }
        "closed_exact_opt_in" => {
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert!(result.has_exact_hermite_recovery);
            assert_eq!(result.primitives.len(), 6);
            assert_eq!(
                result
                    .primitives
                    .iter()
                    .map(|primitive| primitive.triangles.len())
                    .sum::<usize>(),
                12
            );
            let mut bounds = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
            let mut volume_six = 0.;
            for primitive in &result.primitives {
                for point in &primitive.vertices {
                    for axis in 0..3 {
                        bounds[0][axis] = bounds[0][axis].min(point[axis]);
                        bounds[1][axis] = bounds[1][axis].max(point[axis]);
                    }
                }
                for &[a, b, c] in &primitive.triangles {
                    let [a, b, c] = [a, b, c].map(|i| primitive.vertices[i as usize]);
                    volume_six += a[0] * (b[1] * c[2] - b[2] * c[1])
                        + a[1] * (b[2] * c[0] - b[0] * c[2])
                        + a[2] * (b[0] * c[1] - b[1] * c[0]);
                }
            }
            assert_eq!(bounds, [[0.; 3], [1.; 3]]);
            assert!((volume_six.abs() / 6. - 1.).abs() < 1e-10);
        }
        "off" => {
            assert!(!result.has_exact_hermite_recovery);
            assert!(result.primitives.is_empty());
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.contains("unsupported surface HermiteSurf")),
                "{:?}",
                result.diagnostics
            );
        }
        "exact" | "mixed" => {
            assert!(!result.has_exact_hermite_recovery);
            assert_eq!(result.primitives.len(), if case == "exact" { 1 } else { 2 });
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.contains("Hermite surface outside the coordinated repair scope")),
                "{:?}",
                result.diagnostics
            );
        }
        "closed_plus_sheet_opt_in" => {
            assert!(!result.has_exact_hermite_recovery);
            assert_eq!(result.primitives.len(), 8);
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.contains("finite consistently wound edge-manifold with boundary")),
                "{:?}",
                result.diagnostics
            );
        }
        "exact_opt_in" | "mixed_opt_in" => {
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert!(result.has_exact_hermite_recovery);
            assert_eq!(
                result.primitives.len(),
                if case == "exact_opt_in" { 1 } else { 2 }
            );
        }
        "exact_degenerate_opt_in" => {
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert!(result.has_exact_hermite_recovery);
            assert_eq!(result.primitives.len(), 2);
            assert!(
                result
                    .primitives
                    .iter()
                    .any(|primitive| primitive.triangles.is_empty()),
                "the weld-collapsed patch was not removed: {:?}",
                result
                    .primitives
                    .iter()
                    .map(|primitive| primitive.triangles.len())
                    .collect::<Vec<_>>()
            );
            assert!(result.primitives.iter().all(|primitive| {
                !primitive.triangles.is_empty()
                    || (primitive.vertices.is_empty() && primitive.normals.is_empty())
            }));
            assert!(
                result
                    .primitives
                    .iter()
                    .all(|primitive| { primitive.vertices.iter().all(|point| point[2] < 1.) })
            );
            for primitive in &result.primitives {
                let mut referenced = vec![false; primitive.vertices.len()];
                for triangle in &primitive.triangles {
                    for &index in triangle {
                        referenced[index as usize] = true;
                    }
                }
                assert!(
                    referenced.into_iter().all(|is_referenced| is_referenced),
                    "an admitted exact body kept a vertex outside its indexed triangles"
                );
            }
            assert!(
                result
                    .primitives
                    .iter()
                    .map(|primitive| primitive.triangles.len())
                    .sum::<usize>()
                    > 0
            );
        }
        _ => {
            assert!(result.primitives.is_empty());
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.contains("incomplete trim perimeter")),
                "{:?}",
                result.diagnostics
            );
        }
    }
}

#[test]
fn recovery_preserves_public_architectural_exports() {
    use rvt::ifc::saved_meshes::SavedMeshLimits;
    use rvt::ifc::{ExportNote, ExportOptions, run_export};
    use sha2::{Digest, Sha256};
    use std::{
        num::NonZeroUsize,
        path::{Path, PathBuf},
    };

    const CHILD: &str = "RVT_TEST_HERMITE_RECOVERY_EXPORT";
    const RESULT: &str = "hermite-recovery-export ";
    if let Some(fixture) = std::env::var_os(CHILD) {
        let mut file = rvt::RevitFile::open(Path::new(&fixture)).expect("open public sample");
        let limit =
            SavedMeshLimits::default().with_max_graph_values(NonZeroUsize::new(2_000_000).unwrap());
        let run = run_export(
            &mut file,
            &ExportOptions::default().with_saved_mesh_limits(limit),
        )
        .expect("export public sample");
        assert!(run.unread.is_empty(), "the public export is incomplete");
        let saved = run
            .notes
            .iter()
            .find_map(|note| match note {
                ExportNote::SavedMeshes { replaced, .. } => Some(*replaced),
                _ => None,
            })
            .expect("Saved body replacement report");
        let fingerprint = |bytes: Vec<u8>| hex::encode(Sha256::digest(bytes));
        let model = fingerprint(serde_json::to_vec(&run.model).unwrap());
        let diagnostics = fingerprint(serde_json::to_vec(&run.diagnostics).unwrap());
        println!("{RESULT}{}", json!([saved, model, diagnostics]));
        return;
    }
    let Some(dir) = std::env::var_os("RVT_SAMPLE_PROJECTS_DIR") else {
        eprintln!("skipping: RVT_SAMPLE_PROJECTS_DIR is unset");
        return;
    };
    let dir = PathBuf::from(dir);
    let export = |fixture: &Path, recovery: bool| {
        let mut child = Command::new(std::env::current_exe().unwrap());
        for (name, _) in
            std::env::vars_os().filter(|(n, _)| n.to_string_lossy().starts_with("RVT_2085_"))
        {
            child.env_remove(name);
        }
        child
            .args([
                "saved_hermite_recovery::recovery_preserves_public_architectural_exports",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, fixture);
        if recovery {
            child.env(RECOVERY, "1");
        }
        let output = child.output().expect("run isolated public export");
        let stdout = String::from_utf8(output.stdout).expect("read public export result");
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str::<(usize, String, String)>(
            stdout
                .lines()
                .find_map(|line| line.strip_prefix(RESULT))
                .expect("find public export result"),
        )
        .unwrap()
    };
    let mut checked = 0usize;
    for (name, required) in [
        ("2023-racbasicsampleproject.rvt", true),
        ("2024-racbasicsampleproject.rvt", false),
    ] {
        let fixture = dir.join(name);
        if !fixture.is_file() {
            if required {
                eprintln!("skipping: public fixture {name} is unavailable");
            } else {
                eprintln!("note: optional public fixture {name} is not present");
            }
            continue;
        }
        let baseline = export(&fixture, false);
        let trial = export(&fixture, true);
        assert!(baseline.0 > 0, "{name}: no Saved bodies were drawn");
        assert_eq!(
            trial, baseline,
            "{name}: changed Saved count, model, or diagnostics"
        );
        println!("{name}: {} Saved bodies preserved", baseline.0);
        checked += 1;
    }
    if checked == 0 {
        eprintln!(
            "skipping: no public architectural sample under {}",
            dir.display()
        );
    }
}
