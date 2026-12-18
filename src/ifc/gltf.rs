//! glTF 2.0 exporter — dep-free binary GLB emission.
//!
//! Produces a `.glb` file ready to load into Three.js, BabylonJS,
//! Blender, or any glTF 2.0 viewer. Each `BuildingElement` is drawn as the
//! body the STEP writer gives it ([`super::body_geometry`]), at its
//! `location_feet` turned by its `rotation_radians`. A plain rectangular
//! extrusion shares one unit cube, scaled by its node's matrix; every
//! other body (a sketched profile, a steel section, a swept or revolved
//! solid, a brep) has its own mesh. An element with no body gets a node
//! with no mesh. Each element gets a material drawn from
//! `PbrMaterial::from_material_info`, and each material says in its
//! `extras` whether its colour, and its alpha, are the file's or rvt-rs's
//! ([`MaterialExtras`]).
//! A view's visibility and graphics overrides are not read: Revit's own IFC
//! export does not apply them either.
//!
//! Element nodes are in the model's frame, feet with +Z up. glTF is
//! metres with +Y up, so they hang under one root node whose matrix
//! ([`Z_UP_FEET_TO_Y_UP_METRES`]) converts; without it every model lay on
//! its side, ten times too large, in any glTF viewer.
//!
//! GLB file layout (per the glTF 2.0 spec):
//!
//! ```text
//! [u32 magic=0x46546C67 "glTF"] [u32 version=2] [u32 total_length]
//! [u32 json_chunk_length] [u32 chunk_type=0x4E4F534A "JSON"]
//! [json_chunk_length bytes UTF-8 JSON, padded to 4-byte boundary with 0x20]
//! [u32 bin_chunk_length] [u32 chunk_type=0x004E4942 "BIN\0"]
//! [bin_chunk_length bytes binary buffer, padded to 4-byte with 0x00]
//! ```
// Tracker: VW1-04, VW1-06.

use super::body_geometry::{self, Body, Placement, body_mesh, element_body};
use super::entities::{IfcEntity, PropertySet, PropertyValue};
use super::pbr::PbrMaterial;
use super::{IfcModel, MaterialInfo};
use serde::{Deserialize, Serialize};

/// Top-level glTF 2.0 JSON document.
///
/// Matches the glTF spec field names exactly (camelCase) so the
/// serialized JSON is a valid glTF file.
// Tracker: VW1-04.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GltfDocument {
    pub asset: Asset,
    pub scene: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<Scene>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<Node>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meshes: Vec<Mesh>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<Material>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buffers: Vec<Buffer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(rename = "bufferViews")]
    pub buffer_views: Vec<BufferView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accessors: Vec<Accessor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
}

impl Default for Asset {
    fn default() -> Self {
        Self {
            version: "2.0".into(),
            generator: Some("rvt-rs VW1-04".into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scene {
    pub nodes: Vec<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Node {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<usize>,
    /// 16-element column-major transformation matrix. `None` =
    /// identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matrix: Option<[f32; 16]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<usize>,
    /// Application-specific payload. glTF loaders surface this as
    /// the object's `userData`, which is how the viewer maps a
    /// picked mesh back to its entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extras: Option<NodeExtras>,
}

/// Identity and body provenance the viewer needs on every drawable node: the
/// `model.entities` index, Revit ElementId, IFC type and the diagnostics that
/// distinguish a recovered body from a fallback. Loaders expose these fields
/// as `userData`, driving picking, category visibility and overview filtering.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeExtras {
    #[serde(rename = "entityIndex")]
    pub entity_index: usize,
    #[serde(rename = "ifcType")]
    pub ifc_type: String,
    /// Revit ElementId (the IFC Tag), where the decoded element has one.
    #[serde(default, rename = "elementId", skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    /// The final body's provenance, copied from the export model so a viewer
    /// can distinguish native/saved geometry from an explicit fallback box.
    #[serde(
        default,
        rename = "bodySource",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_source: Option<String>,
    /// The explicitly qualified recovery policy used for a body whose normal
    /// saved-mesh route would have refused it, when the export records one.
    #[serde(
        default,
        rename = "bodyRecovery",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_recovery: Option<String>,
    /// Why a candidate kept its fallback body instead of Saved graphics.
    /// This is diagnostics data, not a licence for a viewer to draw a partial
    /// mesh: the exporter remains fail-closed.
    #[serde(
        default,
        rename = "savedMeshRefusal",
        skip_serializing_if = "Option::is_none"
    )]
    pub saved_mesh_refusal: Option<String>,
}

fn node_extras(
    entity_index: usize,
    ifc_type: &str,
    element_id: Option<&str>,
    property_set: Option<&PropertySet>,
) -> NodeExtras {
    let text = |name: &str| {
        property_set?.properties.iter().find_map(|property| {
            (property.name == name)
                .then_some(&property.value)
                .and_then(|value| match value {
                    PropertyValue::Text(text) => Some(text.clone()),
                    _ => None,
                })
        })
    };
    NodeExtras {
        entity_index,
        ifc_type: ifc_type.into(),
        element_id: element_id.map(str::to_owned),
        body_source: text("BodySource"),
        body_recovery: text("ExactHermiteRecovery"),
        saved_mesh_refusal: text("SavedMeshRefusal"),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Mesh {
    pub primitives: Vec<Primitive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Primitive {
    pub attributes: std::collections::BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indices: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<usize>,
    /// 4 = triangle list (the default per the glTF spec).
    #[serde(default)]
    pub mode: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Material {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "pbrMetallicRoughness")]
    pub pbr_metallic_roughness: PbrMetallicRoughness,
    #[serde(default, rename = "doubleSided")]
    pub double_sided: bool,
    #[serde(default, rename = "alphaMode", skip_serializing_if = "Option::is_none")]
    pub alpha_mode: Option<String>,
    /// Where the base colour and its alpha come from (#1812).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extras: Option<MaterialExtras>,
}

/// Where a material's colour and its alpha come from, each [`SOURCE_FILE`] or
/// [`SOURCE_RVT_RS`]. glTF loaders surface it as the material's `userData`.
/// A consumer that stores colour or opacity as the model's data keeps only
/// what is marked `"file"`. Metallic and roughness are always rvt-rs's,
/// guessed from the material's name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialExtras {
    /// `"file"` where the base colour is the Revit material's own (RE-53), and
    /// `"rvt-rs"` where rvt-rs chose it: the category colour
    /// ([`category_colour`]) an element with no material of its own is drawn
    /// in, or the grey of a material whose colour was not read.
    #[serde(rename = "colourSource")]
    pub colour_source: String,
    /// `"file"` where the alpha is one minus the Revit material's own
    /// transparency, on a category's colour too where every material an element
    /// is made of is transparent (the least transparent one's, #2109), and
    /// `"rvt-rs"` where rvt-rs chose it: a category's, or the opaque 1 of a
    /// material whose transparency was not read, whether or not its colour was.
    #[serde(rename = "alphaSource")]
    pub alpha_source: String,
}

/// A [`MaterialExtras`] value read from the file.
pub const SOURCE_FILE: &str = "file";
/// A [`MaterialExtras`] value rvt-rs chose.
pub const SOURCE_RVT_RS: &str = "rvt-rs";

fn sources(colour: &str, alpha: &str) -> Option<MaterialExtras> {
    Some(MaterialExtras {
        colour_source: colour.into(),
        alpha_source: alpha.into(),
    })
}

fn read_or_chosen(read: bool) -> &'static str {
    if read { SOURCE_FILE } else { SOURCE_RVT_RS }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PbrMetallicRoughness {
    /// `[r, g, b, a]` linear 0-1.
    #[serde(rename = "baseColorFactor")]
    pub base_color_factor: [f32; 4],
    #[serde(rename = "metallicFactor")]
    pub metallic_factor: f32,
    #[serde(rename = "roughnessFactor")]
    pub roughness_factor: f32,
}

impl Default for PbrMetallicRoughness {
    fn default() -> Self {
        Self {
            base_color_factor: [0.75, 0.75, 0.75, 1.0],
            metallic_factor: 0.0,
            roughness_factor: 0.6,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Buffer {
    #[serde(rename = "byteLength")]
    pub byte_length: usize,
    /// `None` = embedded in the GLB binary chunk (the common case
    /// for single-file .glb output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BufferView {
    pub buffer: usize,
    #[serde(rename = "byteOffset", default)]
    pub byte_offset: usize,
    #[serde(rename = "byteLength")]
    pub byte_length: usize,
    /// glTF target: 34962 = ARRAY_BUFFER (vertex attrs),
    /// 34963 = ELEMENT_ARRAY_BUFFER (indices). `None` for
    /// unspecified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Accessor {
    #[serde(rename = "bufferView")]
    pub buffer_view: usize,
    #[serde(rename = "byteOffset", default)]
    pub byte_offset: usize,
    /// 5120..5126 per glTF component-type enum:
    /// 5120=i8, 5121=u8, 5122=i16, 5123=u16, 5125=u32, 5126=f32.
    #[serde(rename = "componentType")]
    pub component_type: u32,
    pub count: usize,
    /// `"SCALAR"`, `"VEC2"`, `"VEC3"`, `"VEC4"`, `"MAT4"`, etc.
    #[serde(rename = "type")]
    pub type_: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub max: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub min: Vec<f32>,
}

/// Unit-cube vertex positions ([-0.5, 0.5]³, 24 verts — 4 per
/// face for correct per-face normals). Shared across every
/// element in the first-pass export.
fn unit_cube_vertices() -> [f32; 24 * 3] {
    // 6 faces × 4 verts × 3 coords.
    let h = 0.5_f32;
    [
        // +X face
        h, -h, -h, h, h, -h, h, h, h, h, -h, h, // -X face
        -h, -h, h, -h, h, h, -h, h, -h, -h, -h, -h, // +Y face
        -h, h, -h, -h, h, h, h, h, h, h, h, -h, // -Y face
        h, -h, -h, h, -h, h, -h, -h, h, -h, -h, -h, // +Z face
        -h, -h, h, h, -h, h, h, h, h, -h, h, h, // -Z face
        -h, -h, -h, -h, h, -h, h, h, -h, h, -h, -h,
    ]
}

fn unit_cube_indices() -> [u16; 36] {
    // 2 triangles per face.
    [
        0, 1, 2, 0, 2, 3, // +X
        4, 5, 6, 4, 6, 7, // -X
        8, 9, 10, 8, 10, 11, // +Y
        12, 13, 14, 12, 14, 15, // -Y
        16, 17, 18, 16, 18, 19, // +Z
        20, 21, 22, 20, 22, 23, // -Z
    ]
}

/// Column-major matrix taking the model's frame (feet, +Z up) to glTF's
/// (metres, +Y up): model `(x, y, z)` feet is glTF `(x, z, -y)` metres.
pub const Z_UP_FEET_TO_Y_UP_METRES: [f32; 16] = [
    0.3048, 0.0, 0.0, 0.0, // model X stays X
    0.0, 0.0, -0.3048, 0.0, // model Y is glTF -Z
    0.0, 0.3048, 0.0, 0.0, // model Z (up) is glTF Y (up)
    0.0, 0.0, 0.0, 1.0,
];

/// Build a glTF document + binary buffer from an `IfcModel`
///. Returns `(document, binary_buffer)` — wire into
/// [`write_glb`] for a single-file `.glb` output.
///
/// Every `BuildingElement` becomes a node carrying its entity index and
/// IFC type, a child of the root node that converts the model's frame to
/// glTF's. Its mesh is its body in element-local feet, and its matrix
/// its placement: the shared unit cube scaled, turned and moved for a
/// plain rectangular extrusion, a per-element mesh turned and moved for
/// any other body, and no mesh for an element with none.
// Tracker: VW1-04.
pub fn build_gltf(model: &IfcModel) -> (GltfDocument, Vec<u8>) {
    let mut bin = Vec::<u8>::new();
    let mut doc = GltfDocument::default();

    // Binary layout:
    //   [positions: 24 * VEC3 f32 = 288 bytes]
    //   [indices: 36 * u16 = 72 bytes → pad to 4-aligned = 72]
    let positions = unit_cube_vertices();
    let pos_bytes = bytemuck_cast_f32(&positions);
    let pos_offset = 0;
    let pos_len = pos_bytes.len();
    bin.extend_from_slice(&pos_bytes);
    pad_to_4(&mut bin);

    let indices = unit_cube_indices();
    let idx_bytes = bytemuck_cast_u16(&indices);
    let idx_offset = bin.len();
    let idx_len = idx_bytes.len();
    bin.extend_from_slice(&idx_bytes);
    pad_to_4(&mut bin);

    // BufferView 0: positions.
    doc.buffer_views.push(BufferView {
        buffer: 0,
        byte_offset: pos_offset,
        byte_length: pos_len,
        target: Some(34962), // ARRAY_BUFFER
    });
    // BufferView 1: indices.
    doc.buffer_views.push(BufferView {
        buffer: 0,
        byte_offset: idx_offset,
        byte_length: idx_len,
        target: Some(34963), // ELEMENT_ARRAY_BUFFER
    });

    // Accessor 0: POSITION (VEC3 f32, 24 verts).
    doc.accessors.push(Accessor {
        buffer_view: 0,
        byte_offset: 0,
        component_type: 5126, // f32
        count: 24,
        type_: "VEC3".into(),
        min: vec![-0.5, -0.5, -0.5],
        max: vec![0.5, 0.5, 0.5],
    });
    // Accessor 1: indices (SCALAR u16, 36 indices).
    doc.accessors.push(Accessor {
        buffer_view: 1,
        byte_offset: 0,
        component_type: 5123, // u16
        count: 36,
        type_: "SCALAR".into(),
        ..Accessor {
            buffer_view: 0,
            byte_offset: 0,
            component_type: 0,
            count: 0,
            type_: String::new(),
            max: Vec::new(),
            min: Vec::new(),
        }
    });

    // Materials — one per model.materials entry via PbrMaterial.
    for m in &model.materials {
        let pbr = PbrMaterial::from_material_info(m);
        let mat = Material {
            name: Some(m.name.clone()),
            pbr_metallic_roughness: PbrMetallicRoughness {
                base_color_factor: [
                    pbr.base_color_rgb[0],
                    pbr.base_color_rgb[1],
                    pbr.base_color_rgb[2],
                    pbr.alpha,
                ],
                metallic_factor: pbr.metallic,
                roughness_factor: pbr.roughness,
            },
            double_sided: pbr.double_sided,
            alpha_mode: if pbr.alpha < 1.0 {
                Some("BLEND".into())
            } else {
                None
            },
            // A walker-decoded material reads its colour and its transparency
            // from two fields, so either may be read without the other.
            extras: sources(
                read_or_chosen(m.color_packed.is_some()),
                read_or_chosen(m.transparency.is_some()),
            ),
        };
        doc.materials.push(mat);
    }

    // An element with no material of its own takes its category's colour,
    // one material per category, after the model's own.
    let mut category_materials: std::collections::BTreeMap<String, usize> = Default::default();
    // The same, for a body that keeps its category's colour but takes its
    // alpha from the materials it is made of, every one of them transparent
    // (#2109). Keyed by category and alpha bits so two elements in one category
    // cannot overwrite each other.
    let mut category_alpha_materials: std::collections::BTreeMap<(String, u32), usize> =
        Default::default();
    // Layer colours (RE-53), one material per colour and alpha.
    let mut layer_materials: std::collections::BTreeMap<(u32, u32), usize> = Default::default();
    // A material can serve a closed body, a face set whose winding is unknown,
    // and a mixed body with explicit opposite windings. Cache the required
    // single- or two-sided variant without mutating the shared original.
    let mut sided_materials: std::collections::BTreeMap<(usize, bool), usize> = Default::default();
    // A family instance whose type draws in one material (RE-82) takes that
    // material's colour, when the colour was read (RE-53). One drawn in
    // several keeps its category's: a single body cannot show which part is
    // which.
    let single_material: std::collections::BTreeMap<usize, usize> = model
        .material_constituent_sets
        .iter()
        .filter_map(|set| match set.material_indices.as_slice() {
            [material]
                if model
                    .materials
                    .get(*material)
                    .is_some_and(|info| info.color_packed.is_some()) =>
            {
                Some(
                    set.elements
                        .iter()
                        .map(move |&element| (element, *material)),
                )
            }
            _ => None,
        })
        .flatten()
        // A member written with a material profile set of one material
        // (RE-105) takes it the same way.
        .chain(
            model
                .entities
                .iter()
                .enumerate()
                .filter_map(|(index, entity)| match entity {
                    IfcEntity::BuildingElement {
                        material_profile_set_index: Some(set),
                        ..
                    } => match model.material_profile_sets.get(*set)?.profiles.as_slice() {
                        [profile]
                            if model
                                .materials
                                .get(profile.material_index)
                                .is_some_and(|info| info.color_packed.is_some()) =>
                        {
                            Some((index, profile.material_index))
                        }
                        _ => None,
                    },
                    _ => None,
                }),
        )
        .collect();

    // A body this exporter draws whole, the shared box or its own mesh, cannot
    // show one material per part. One made only of transparent materials, a
    // glass panel, keeps its category's colour and takes their alpha instead of
    // the category's (#2109). One that also holds an opaque material, or a
    // material whose transparency was not read, keeps its category's alpha:
    // drawn at its glass's, a door with a glass panel would look all glass.
    let mut element_alpha: std::collections::BTreeMap<usize, f32> = Default::default();
    for set in &model.material_constituent_sets {
        // An index past the model's materials names no material, so its
        // elements keep their category's alpha.
        let Some(materials) = set
            .material_indices
            .iter()
            .map(|index| model.materials.get(*index))
            .collect::<Option<Vec<&MaterialInfo>>>()
        else {
            continue;
        };
        // A set of one material whose colour was read is used outright by
        // `single_material` above, alpha included. Every other shape (several
        // materials, or one whose colour was not read) keeps the category's
        // colour and takes the alpha here.
        let used_outright =
            matches!(materials.as_slice(), [material] if material.color_packed.is_some());
        if used_outright {
            continue;
        }
        if let Some(alpha) = all_transparent_alpha(materials) {
            for &element in &set.elements {
                element_alpha.insert(element, alpha);
            }
        }
    }
    // A member with a single-profile material set whose colour was not read
    // takes the same alpha (RE-105); a set of several profiles cannot name one
    // part, so it keeps the category's opaque material.
    for (index, entity) in model.entities.iter().enumerate() {
        let IfcEntity::BuildingElement {
            material_profile_set_index: Some(set),
            ..
        } = entity
        else {
            continue;
        };
        let Some(profile) =
            model
                .material_profile_sets
                .get(*set)
                .and_then(|set| match set.profiles.as_slice() {
                    [profile] => Some(profile),
                    _ => None,
                })
        else {
            continue;
        };
        let Some(material) = model.materials.get(profile.material_index) else {
            continue;
        };
        if material.color_packed.is_some() {
            continue;
        }
        if let Some(alpha) = all_transparent_alpha([material]) {
            element_alpha.entry(index).or_insert(alpha);
        }
    }
    // A layered element whose body is not drawn in layers takes the same
    // opacity from its layer set's materials.
    for (index, entity) in model.entities.iter().enumerate() {
        let IfcEntity::BuildingElement {
            material_layer_set_index: Some(set),
            ..
        } = entity
        else {
            continue;
        };
        let Some(set) = model.material_layer_sets.get(*set) else {
            continue;
        };
        // A layer with no material, or one past the model's, keeps the
        // element at its category's alpha.
        let Some(materials) = set
            .layers
            .iter()
            .map(|layer| {
                layer
                    .material_index
                    .and_then(|index| model.materials.get(index))
            })
            .collect::<Option<Vec<&MaterialInfo>>>()
        else {
            continue;
        };
        if let Some(alpha) = all_transparent_alpha(materials) {
            element_alpha.entry(index).or_insert(alpha);
        }
    }

    // Per-element: a node carrying the entity's identity, with the
    // shared cube or its own mesh.
    let mut scene_nodes: Vec<usize> = Vec::new();
    for (entity_index, ent) in model.entities.iter().enumerate() {
        let IfcEntity::BuildingElement {
            ifc_type,
            name,
            type_guid,
            material_index,
            property_set,
            location_feet,
            rotation_radians,
            ..
        } = ent
        else {
            continue;
        };
        // An opening is a void in its host, not a solid (RE-84).
        if ifc_type == "IFCOPENINGELEMENT" {
            continue;
        }
        let placement = Placement::new(*location_feet, *rotation_radians);
        let extras = node_extras(
            entity_index,
            ifc_type,
            type_guid.as_deref(),
            property_set.as_ref(),
        );
        let body = element_body(ent, &model.representation_maps);
        let (c, s) = (placement.cos as f32, placement.sin as f32);
        let [tx, ty, tz] = placement.origin.map(|v| v as f32);
        let body_matrix = [
            c,
            s,
            0.0,
            0.0,
            if s == 0.0 { 0.0 } else { -s },
            c,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            tx,
            ty,
            tz,
            1.0,
        ];
        // RE-53: a layered element is one node per layer, each in its
        // material's colour, all carrying the element's identity.
        let layered = type_guid
            .as_deref()
            .and_then(|tag| tag.parse::<u32>().ok())
            .and_then(|id| model.element_layers.get(&id));
        if let (Some(layers), Some(body)) = (layered, body) {
            let [nx, ny] = layers.exterior_normal;
            let local = [
                nx * placement.cos + ny * placement.sin,
                -nx * placement.sin + ny * placement.cos,
            ];
            let widths: Vec<f64> = layers.layers.iter().map(|l| l.width_feet).collect();
            let meshes = match body {
                Body::Extrusion(extrusion) if layers.stacked => {
                    body_geometry::stacked_extrusion_meshes(extrusion, &widths)
                }
                Body::Extrusion(extrusion) => {
                    body_geometry::layered_extrusion_meshes(extrusion, local, &widths)
                }
                Body::Solid(shape) if !layers.stacked => {
                    body_geometry::layered_stepped_meshes(shape, local, &widths)
                        .or_else(|| body_geometry::one_layer_solid_meshes(shape, local, &widths))
                }
                _ => None,
            };
            if let Some(meshes) = meshes {
                for (mesh, band) in meshes.iter().zip(&layers.layers) {
                    let Some((position, indices)) = push_mesh(&mut doc, &mut bin, mesh) else {
                        continue;
                    };
                    let material = match band.color_packed {
                        Some(packed) => {
                            let rgb = ((packed & 0xff) << 16)
                                | (packed & 0xff00)
                                | ((packed >> 16) & 0xff);
                            let alpha = (1.0 - band.transparency.clamp(0.0, 1.0)) as f32;
                            *layer_materials
                                .entry((rgb, alpha.to_bits()))
                                .or_insert_with(|| {
                                    doc.materials.push(colour_material(
                                        format!("Layer {rgb:06x}"),
                                        rgb,
                                        alpha,
                                        SOURCE_FILE,
                                    ));
                                    doc.materials.len() - 1
                                })
                        }
                        None => *category_materials
                            .entry(ifc_type.clone())
                            .or_insert_with(|| {
                                doc.materials.push(category_material(ifc_type));
                                doc.materials.len() - 1
                            }),
                    };
                    let material = material_for_sides(
                        &mut doc,
                        &mut sided_materials,
                        Some(material),
                        mesh.double_sided,
                        mesh.materialized_two_sided,
                    )
                    .expect("a layer material was just inserted");
                    let mut attributes = std::collections::BTreeMap::new();
                    attributes.insert("POSITION".into(), position);
                    let mesh_idx = doc.meshes.len();
                    doc.meshes.push(Mesh {
                        primitives: vec![Primitive {
                            attributes,
                            indices: Some(indices),
                            material: Some(material),
                            mode: 4,
                        }],
                        name: Some(name.clone()),
                    });
                    let node_idx = doc.nodes.len();
                    doc.nodes.push(Node {
                        name: Some(name.clone()),
                        mesh: Some(mesh_idx),
                        matrix: Some(body_matrix),
                        children: Vec::new(),
                        extras: Some(extras.clone()),
                    });
                    scene_nodes.push(node_idx);
                }
                continue;
            }
        }
        // (accessor pair, matrix, the body's runs of triangles by alpha: empty
        // for one material over the whole body, whether its material is
        // two-sided)
        let drawn: Option<Drawn> = match body {
            Some(Body::Extrusion(ex))
                if ex.profile_override.is_none()
                    && [ex.width_feet, ex.depth_feet, ex.height_feet]
                        .iter()
                        .all(|v| v.is_finite() && *v > 0.0) =>
            {
                let (sx, sy, sz) = (
                    ex.width_feet as f32,
                    ex.depth_feet as f32,
                    ex.height_feet as f32,
                );
                // Translate · rotate about Z · scale the unit cube, whose
                // base sits half its height below its centre.
                Some((
                    (0, 1),
                    [
                        c * sx,
                        s * sx,
                        0.0,
                        0.0,
                        if s == 0.0 { 0.0 } else { -s * sy },
                        c * sy,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        sz,
                        0.0,
                        tx,
                        ty,
                        tz + sz * 0.5,
                        1.0,
                    ],
                    Vec::new(),
                    false,
                    false,
                ))
            }
            Some(body) => body_mesh(body).and_then(|mut mesh| {
                // #2112: a door, window or lamp whose parts are of glass and of
                // other materials, each part drawn at its own material's alpha.
                let runs = model
                    .part_materials
                    .get(&entity_index)
                    .map(|runs| order_by_material(&mut mesh, runs))
                    .unwrap_or_default();
                let accessors = push_mesh(&mut doc, &mut bin, &mesh)?;
                Some((
                    accessors,
                    body_matrix,
                    runs,
                    mesh.double_sided,
                    mesh.materialized_two_sided,
                ))
            }),
            None => None,
        };
        // The one place every element's transform reaches the file: a matrix
        // that is not finite is drawn as no geometry, as `push_mesh` refuses
        // positions that are not, whatever upstream made it (#1845).
        let drawn = drawn.filter(|(_, matrix, _, _, _)| matrix.iter().all(|v| v.is_finite()));
        let (mesh, matrix) = match drawn {
            Some(((position, indices), matrix, runs, double_sided, materialized_two_sided)) => {
                // An index past the model's materials names none, as the STEP
                // writer drops it: in glTF it would point past `materials[]`
                // and make the whole file invalid.
                let own_material = material_index
                    .filter(|&index| index < model.materials.len())
                    .or_else(|| single_material.get(&entity_index).copied());
                let material =
                    match own_material {
                        Some(material) => Some(material),
                        None => {
                            // Windows and curtain panels already draw in a translucent
                            // category colour, and keep it, as rooms keep theirs.
                            let alpha = element_alpha
                                .get(&entity_index)
                                .copied()
                                .filter(|_| category_colour(ifc_type).1 >= 1.0);
                            Some(match alpha {
                                None => *category_materials.entry(ifc_type.clone()).or_insert_with(
                                    || {
                                        doc.materials.push(category_material(ifc_type));
                                        doc.materials.len() - 1
                                    },
                                ),
                                Some(alpha) => *category_alpha_materials
                                    .entry((ifc_type.clone(), alpha.to_bits()))
                                    .or_insert_with(|| {
                                        doc.materials
                                            .push(transparent_category_material(ifc_type, alpha));
                                        doc.materials.len() - 1
                                    }),
                            })
                        }
                    };
                let material = material_for_sides(
                    &mut doc,
                    &mut sided_materials,
                    material,
                    double_sided,
                    materialized_two_sided,
                );
                let mut attributes = std::collections::BTreeMap::new();
                attributes.insert("POSITION".into(), position);
                let primitives = if runs.is_empty() {
                    vec![Primitive {
                        attributes,
                        indices: Some(indices),
                        material,
                        mode: 4, // TRIANGLES
                    }]
                } else {
                    // One primitive per run over the shared positions, each
                    // reading its own span of the body's indices.
                    // The first run reads the body's own index accessor, narrowed to its
                    // span, so that no accessor is left unused.
                    let template = doc.accessors[indices].clone();
                    runs.iter()
                        .enumerate()
                        .map(|(i, run)| {
                            let mut accessor = template.clone();
                            accessor.byte_offset = run.first * 12;
                            accessor.count = run.count * 3;
                            let accessor_index = if i == 0 {
                                doc.accessors[indices] = accessor;
                                indices
                            } else {
                                doc.accessors.push(accessor);
                                doc.accessors.len() - 1
                            };
                            // A see-through part in its own material, at its alpha;
                            // every other part keeps the element's, drawn opaque in its
                            // category's colour where that is see-through (a window's).
                            let blended = |m: usize| {
                                doc.materials
                                    .get(m)
                                    .is_some_and(|m| m.alpha_mode.as_deref() == Some("BLEND"))
                            };
                            let material = match run.material {
                                Some(m) if m < model.materials.len() => Some(m),
                                _ if material.is_some_and(blended) => Some(
                                    *category_alpha_materials
                                        .entry((ifc_type.clone(), 1.0f32.to_bits()))
                                        .or_insert_with(|| {
                                            doc.materials.push(opaque_category_material(ifc_type));
                                            doc.materials.len() - 1
                                        }),
                                ),
                                _ => material,
                            };
                            let material = material_for_sides(
                                &mut doc,
                                &mut sided_materials,
                                material,
                                double_sided,
                                materialized_two_sided,
                            );
                            Primitive {
                                attributes: attributes.clone(),
                                indices: Some(accessor_index),
                                material,
                                mode: 4, // TRIANGLES
                            }
                        })
                        .collect()
                };
                // One node per run, as a layered element is drawn (RE-53), each
                // carrying the element's identity: the viewer picks and hides an
                // element by the node a mesh hangs on.
                let mut primitives = primitives.into_iter();
                let first = primitives.next();
                for primitive in primitives {
                    let mesh_idx = doc.meshes.len();
                    doc.meshes.push(Mesh {
                        primitives: vec![primitive],
                        name: Some(name.clone()),
                    });
                    let node_idx = doc.nodes.len();
                    doc.nodes.push(Node {
                        name: Some(name.clone()),
                        mesh: Some(mesh_idx),
                        matrix: Some(matrix),
                        children: Vec::new(),
                        extras: Some(extras.clone()),
                    });
                    scene_nodes.push(node_idx);
                }
                let mesh_idx = doc.meshes.len();
                doc.meshes.push(Mesh {
                    primitives: first.into_iter().collect(),
                    name: Some(name.clone()),
                });
                (Some(mesh_idx), Some(matrix))
            }
            None => (None, None),
        };
        let node_idx = doc.nodes.len();
        doc.nodes.push(Node {
            name: Some(name.clone()),
            mesh,
            matrix,
            children: Vec::new(),
            extras: Some(extras),
        });
        scene_nodes.push(node_idx);
    }

    // Buffer (singular — GLB embeds the whole bin chunk as buffer 0).
    doc.buffers.push(Buffer {
        byte_length: bin.len(),
        uri: None,
    });
    let root = doc.nodes.len();
    doc.nodes.push(Node {
        name: Some("model".into()),
        mesh: None,
        matrix: Some(Z_UP_FEET_TO_Y_UP_METRES),
        children: scene_nodes,
        extras: None,
    });
    doc.scenes.push(Scene { nodes: vec![root] });
    doc.scene = Some(0);

    (doc, bin)
}

/// The sRGB colour, and the alpha, an element with no material of its own
/// is drawn in: its category's, from the viewer design system's gray, blue,
/// red, green and amber ramps, in the hues of the plan's palette
/// ([`super::sheet`]). Blue-6 is left to the viewer's selection highlight.
/// Glass-like categories are translucent, and spaces faint enough not to
/// hide the building they fill. None of it is read from the file: the GLB
/// marks both the colour and the alpha of these materials `"rvt-rs"`
/// ([`MaterialExtras`]).
pub fn category_colour(ifc_type: &str) -> (u32, f32) {
    match ifc_type {
        "IFCWALL" | "IFCWALLSTANDARDCASE" | "IFCCURTAINWALL" => (0xCDCED0, 1.0),
        "IFCSLAB" | "IFCROOF" | "IFCCOVERING" => (0x909398, 1.0),
        "IFCDOOR" => (0xF59E0B, 1.0),
        "IFCWINDOW" | "IFCPLATE" => (0x8FC1FF, 0.45),
        "IFCCOLUMN" => (0xDC2626, 1.0),
        "IFCBEAM" | "IFCMEMBER" => (0xF87171, 1.0),
        "IFCSTAIR" | "IFCSTAIRFLIGHT" | "IFCRAILING" | "IFCRAMP" | "IFCRAMPFLIGHT" => {
            (0x92400E, 1.0)
        }
        "IFCFURNITURE" | "IFCFURNISHINGELEMENT" | "IFCSYSTEMFURNITUREELEMENT" => (0x16A34A, 1.0),
        "IFCSPACE" => (0x3D94FF, 0.12),
        _ => (0xB2B4B8, 1.0),
    }
}

/// The material a category's colour makes, named for the category.
fn category_material(ifc_type: &str) -> Material {
    let (rgb, alpha) = category_colour(ifc_type);
    colour_material(format!("Category {ifc_type}"), rgb, alpha, SOURCE_RVT_RS)
}

/// A material of one sRGB colour (`0xRRGGBB`) and alpha, both from `source`.
/// glTF base colours are linear, so the colour is linearised.
fn colour_material(name: String, rgb: u32, alpha: f32, source: &str) -> Material {
    let linear = |shift: u32| {
        let c = ((rgb >> shift) & 0xff) as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Material {
        name: Some(name),
        pbr_metallic_roughness: PbrMetallicRoughness {
            base_color_factor: [linear(16), linear(8), linear(0), alpha],
            metallic_factor: 0.0,
            roughness_factor: 0.8,
        },
        double_sided: alpha < 1.0,
        alpha_mode: (alpha < 1.0).then(|| "BLEND".into()),
        extras: sources(source, source),
    }
}

/// The alpha a body drawn whole takes from the materials it is made of, where
/// every one was read as transparent: the least transparent one's, so no part is
/// drawn fainter than it is (#2109). `None` for no material, for one whose
/// transparency was not read or lies outside 0 to 1, and for one read as
/// opaque: that body keeps its category's alpha.
fn all_transparent_alpha<'a>(materials: impl IntoIterator<Item = &'a MaterialInfo>) -> Option<f32> {
    let mut alpha: Option<f32> = None;
    for material in materials {
        let transparency = material.transparency.filter(|t| (0.0..=1.0).contains(t))?;
        if transparency <= 0.0 {
            return None;
        }
        let candidate = PbrMaterial::from_material_info(material).alpha;
        alpha = Some(alpha.map_or(candidate, |current: f32| current.max(candidate)));
    }
    alpha.filter(|alpha| *alpha < 1.0)
}

/// A category's colour at the alpha of the transparent materials an element is
/// made of ([`all_transparent_alpha`]): the colour is rvt-rs's, the alpha one
/// minus a Revit material's own transparency, so the two are marked apart.
fn transparent_category_material(ifc_type: &str, alpha: f32) -> Material {
    let (rgb, _) = category_colour(ifc_type);
    let mut material = colour_material(
        format!("Category {ifc_type} transparent"),
        rgb,
        alpha,
        SOURCE_RVT_RS,
    );
    material.extras = sources(SOURCE_RVT_RS, SOURCE_FILE);
    material
}

/// A category's colour at full alpha, for the opaque parts of an element whose
/// category draws translucent (a window's frame, #2112).
fn opaque_category_material(ifc_type: &str) -> Material {
    let (rgb, _) = category_colour(ifc_type);
    colour_material(
        format!("Category {ifc_type} opaque"),
        rgb,
        1.0,
        SOURCE_RVT_RS,
    )
}

/// A mesh whose winding is not known uses glTF's material-level two-sided
/// rendering instead of storing a second, reverse-wound copy of every
/// triangle. A mixed compound already has explicit opposite windings and must
/// be single-sided, even when its shared source material is transparent and
/// therefore normally two-sided. The required material clone is cached in
/// either direction without mutating the shared original.
fn material_for_sides(
    doc: &mut GltfDocument,
    variants: &mut std::collections::BTreeMap<(usize, bool), usize>,
    material: Option<usize>,
    double_sided: bool,
    materialized_two_sided: bool,
) -> Option<usize> {
    let index = material?;
    let required = if double_sided {
        Some(true)
    } else if materialized_two_sided {
        Some(false)
    } else {
        None
    };
    let Some(required) = required else {
        return Some(index);
    };
    if doc
        .materials
        .get(index)
        .is_some_and(|material| material.double_sided == required)
    {
        return Some(index);
    }
    if let Some(&variant) = variants.get(&(index, required)) {
        return Some(variant);
    }
    let mut variant = doc.materials.get(index)?.clone();
    variant.double_sided = required;
    let variant_index = doc.materials.len();
    doc.materials.push(variant);
    variants.insert((index, required), variant_index);
    Some(variant_index)
}

/// An element's drawn body: its (POSITION, indices) accessors, its matrix, its
/// runs of triangles by alpha (empty for one material over the whole body),
/// whether those materials must draw both sides, and whether opposite windings
/// already materialised in the indices require a single-sided material.
type Drawn = ((usize, usize), [f32; 16], Vec<MaterialRun>, bool, bool);

/// A span of a body's triangles drawn in one material (#2112): `material` is
/// the model material its parts' render style names, `None` for the element's
/// own.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MaterialRun {
    first: usize,
    count: usize,
    material: Option<usize>,
}

/// Reorder `mesh`'s triangles part by part into one span per material its parts
/// name (each part's triangles and material,
/// [`super::IfcModel::part_materials`]), and return the spans. Empty, and
/// `mesh` left as it was, when the runs do not cover its triangles exactly or
/// name one material only.
fn order_by_material(mesh: &mut body_geometry::Mesh, runs: &[super::PartRun]) -> Vec<MaterialRun> {
    let total: usize = runs.iter().map(|run| run.triangles).sum();
    if total == 0 || mesh.triangles.len() != total {
        return Vec::new();
    }
    let mut groups: std::collections::BTreeMap<Option<usize>, Vec<[u32; 3]>> = Default::default();
    let mut at = 0;
    for run in runs {
        groups
            .entry(run.material_index)
            .or_default()
            .extend_from_slice(&mesh.triangles[at..at + run.triangles]);
        at += run.triangles;
    }
    if groups.len() < 2 {
        return Vec::new();
    }
    let mut triangles = Vec::with_capacity(total);
    let mut spans = Vec::with_capacity(groups.len());
    for (material, group) in groups {
        spans.push(MaterialRun {
            first: triangles.len(),
            count: group.len(),
            material,
        });
        triangles.extend(group);
    }
    mesh.triangles = triangles;
    spans
}

/// Append `mesh` to the binary buffer as f32 positions and u32 indices,
/// with a buffer view and an accessor for each. Returns the
/// `(POSITION, indices)` accessor indices, or `None` for an empty mesh or
/// one past `u32` indexing.
fn push_mesh(
    doc: &mut GltfDocument,
    bin: &mut Vec<u8>,
    mesh: &body_geometry::Mesh,
) -> Option<(usize, usize)> {
    if mesh.is_empty() || u32::try_from(mesh.vertices.len()).is_err() {
        return None;
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let positions: Vec<f32> = mesh
        .vertices
        .iter()
        .flat_map(|v| {
            let p = v.map(|c| c as f32);
            for axis in 0..3 {
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
            p
        })
        .collect();
    if !positions.iter().all(|v| v.is_finite()) {
        return None;
    }
    let indices: Vec<u8> = mesh
        .triangles
        .iter()
        .flatten()
        .flat_map(|i| i.to_le_bytes())
        .collect();

    let position_offset = bin.len();
    bin.extend_from_slice(&bytemuck_cast_f32(&positions));
    let position_view = doc.buffer_views.len();
    doc.buffer_views.push(BufferView {
        buffer: 0,
        byte_offset: position_offset,
        byte_length: bin.len() - position_offset,
        target: Some(34962), // ARRAY_BUFFER
    });
    pad_to_4(bin);
    let index_offset = bin.len();
    bin.extend_from_slice(&indices);
    let index_view = doc.buffer_views.len();
    doc.buffer_views.push(BufferView {
        buffer: 0,
        byte_offset: index_offset,
        byte_length: indices.len(),
        target: Some(34963), // ELEMENT_ARRAY_BUFFER
    });
    pad_to_4(bin);

    let position = doc.accessors.len();
    doc.accessors.push(Accessor {
        buffer_view: position_view,
        byte_offset: 0,
        component_type: 5126, // f32
        count: mesh.vertices.len(),
        type_: "VEC3".into(),
        min: min.to_vec(),
        max: max.to_vec(),
    });
    let index = doc.accessors.len();
    doc.accessors.push(Accessor {
        buffer_view: index_view,
        byte_offset: 0,
        component_type: 5125, // u32
        count: mesh.triangles.len() * 3,
        type_: "SCALAR".into(),
        min: Vec::new(),
        max: Vec::new(),
    });
    Some((position, index))
}

/// Write a GLB (binary glTF) file to `out` given a JSON document
/// + binary buffer.
///
/// Spec reference: <https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html#glb-file-format-specification>
// Tracker: VW1-04.
pub fn write_glb(doc: &GltfDocument, bin: &[u8], out: &mut Vec<u8>) {
    let json_text = serde_json::to_string(doc).expect("serialize glTF doc");
    let mut json_bytes = json_text.into_bytes();
    // Pad JSON chunk to 4-byte boundary with ASCII space (per spec).
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_padded = bin.to_vec();
    while !bin_padded.len().is_multiple_of(4) {
        bin_padded.push(0);
    }

    // Header: 12 bytes (magic + version + total length).
    let total_len = 12 + 8 + json_bytes.len() + 8 + bin_padded.len();
    out.extend_from_slice(&0x4654_6C67_u32.to_le_bytes()); // "glTF"
    out.extend_from_slice(&2_u32.to_le_bytes()); // version
    out.extend_from_slice(&(total_len as u32).to_le_bytes());

    // JSON chunk.
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534A_u32.to_le_bytes()); // "JSON"
    out.extend_from_slice(&json_bytes);

    // BIN chunk.
    out.extend_from_slice(&(bin_padded.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942_u32.to_le_bytes()); // "BIN\0"
    out.extend_from_slice(&bin_padded);
}

/// [`write_glb`] to any writer: the header, the JSON chunk and the binary
/// chunk go out in turn from where they are, so the binary buffer is neither
/// copied to be padded nor copied again into a `Vec` beside itself. The bytes
/// are the ones [`write_glb`] writes. A GLB whose length does not fit the
/// format's 32-bit lengths is an error here and not a file with a wrapped
/// length.
///
/// # Errors
///
/// The writer's error, or `InvalidInput` for a document that does not
/// serialize or a GLB over 4 GiB.
// Tracker: VW1-04.
pub fn write_glb_to<W: std::io::Write>(
    doc: &GltfDocument,
    bin: &[u8],
    out: &mut W,
) -> std::io::Result<()> {
    let json_text = serde_json::to_string(doc).map_err(std::io::Error::other)?;
    // The JSON chunk is padded with ASCII spaces and the binary chunk with
    // zeros, to 4-byte boundaries (per spec).
    let json_pad = (4 - json_text.len() % 4) % 4;
    let bin_pad = (4 - bin.len() % 4) % 4;
    let json_len = json_text.len() + json_pad;
    let bin_len = bin.len() + bin_pad;
    let too_long = |_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a GLB is limited to 4 GiB by the 32-bit lengths of its format",
        )
    };
    let total_len = u32::try_from(12 + 8 + json_len + 8 + bin_len).map_err(too_long)?;
    // Header: 12 bytes (magic + version + total length).
    out.write_all(&0x4654_6C67_u32.to_le_bytes())?; // "glTF"
    out.write_all(&2_u32.to_le_bytes())?; // version
    out.write_all(&total_len.to_le_bytes())?;
    // JSON chunk. Its length is below the total, which fits.
    out.write_all(&(json_len as u32).to_le_bytes())?;
    out.write_all(&0x4E4F_534A_u32.to_le_bytes())?; // "JSON"
    out.write_all(json_text.as_bytes())?;
    out.write_all(&b"   "[..json_pad])?;
    // BIN chunk.
    out.write_all(&(bin_len as u32).to_le_bytes())?;
    out.write_all(&0x004E_4942_u32.to_le_bytes())?; // "BIN\0"
    out.write_all(bin)?;
    out.write_all(&[0_u8; 3][..bin_pad])
}

/// One-call convenience: `IfcModel` → GLB bytes.
///
/// # Examples
///
/// ```
/// use rvt::RevitFile;
/// use rvt::ifc::{Exporter, RvtDocExporter, gltf::model_to_glb};
///
/// let mut rf = RevitFile::open("corpus/tier1/architectural-2024/architectural-2024.rvt")?;
/// let glb = model_to_glb(&RvtDocExporter.export(&mut rf)?);
/// assert_eq!(&glb[..4], b"glTF");
/// # Ok::<(), rvt::Error>(())
/// ```
pub fn model_to_glb(model: &IfcModel) -> Vec<u8> {
    let (doc, bin) = build_gltf(model);
    let mut out = Vec::new();
    write_glb(&doc, &bin, &mut out);
    out
}

// ---- Internal: dep-free f32/u16 slice-to-bytes casts ----

fn bytemuck_cast_f32(src: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 4);
    for &v in src {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn bytemuck_cast_u16(src: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 2);
    for &v in src {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn pad_to_4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

// `write_glb_to` is a second writer of the format `write_glb` writes (#1883).
// The ways it can fail: a chunk padded with the wrong byte or to the wrong
// length, a length field that does not match the bytes, the two writers
// drifting apart on one remainder of the lengths mod 4, and a writer's error
// swallowed. Each is a case below; no file or other I/O is involved.
#[cfg(test)]
mod tests {
    use super::{GltfDocument, build_gltf, node_extras, write_glb, write_glb_to};
    use crate::ifc::body_geometry::solid_mesh;
    use crate::ifc::entities::{
        BrepTriangle, Extrusion, IfcEntity, Property, PropertySet, PropertyValue, SolidShape,
    };
    use crate::ifc::{ElementLayers, IfcModel, LayerBand, MaterialInfo, PartRun};
    use std::io::{self, Write};

    /// A document whose JSON text is `extra` bytes longer than the empty one.
    fn document(extra: usize) -> GltfDocument {
        let mut doc = GltfDocument::default();
        doc.asset
            .generator
            .as_mut()
            .expect("the default has a generator")
            .push_str(&"x".repeat(extra));
        doc
    }

    fn written(doc: &GltfDocument, bin: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_glb_to(doc, bin, &mut out).expect("a Vec takes any write");
        out
    }

    fn le(bytes: &[u8]) -> usize {
        u32::from_le_bytes(bytes.try_into().expect("four bytes")) as usize
    }

    fn body_element(
        element_id: &str,
        ifc_type: &str,
        solid_shape: SolidShape,
        material_index: Option<usize>,
    ) -> IfcEntity {
        IfcEntity::BuildingElement {
            ifc_type: ifc_type.into(),
            name: format!("Two-sided test {element_id}"),
            type_guid: Some(element_id.into()),
            predefined_type: None,
            storey_index: None,
            material_index,
            property_set: None,
            location_feet: Some([0.; 3]),
            rotation_radians: None,
            extrusion: None,
            host_element_index: None,
            material_layer_set_index: None,
            material_profile_set_index: None,
            solid_shape: Some(solid_shape),
            representation_map_index: None,
        }
    }

    fn assert_node_extras_carry_body_provenance_and_saved_mesh_refusal() {
        let set = PropertySet {
            name: "RvtElementRecord".into(),
            properties: vec![
                Property {
                    name: "BodySource".into(),
                    value: PropertyValue::Text("partition_element_record_bbox".into()),
                },
                Property {
                    name: "SavedMeshRefusal".into(),
                    value: PropertyValue::Text("partial: unsupported surface HermiteSurf".into()),
                },
                Property {
                    name: "ExactHermiteRecovery".into(),
                    value: PropertyValue::Text(
                        crate::ifc::saved_meshes::EXACT_HERMITE_RECOVERY_POLICY.into(),
                    ),
                },
            ],
        };

        let extras = node_extras(17, "IFCROOF", Some("19800476"), Some(&set));
        assert_eq!(extras.entity_index, 17);
        assert_eq!(extras.ifc_type, "IFCROOF");
        assert_eq!(extras.element_id.as_deref(), Some("19800476"));
        assert_eq!(
            extras.body_source.as_deref(),
            Some("partition_element_record_bbox")
        );
        assert_eq!(
            extras.saved_mesh_refusal.as_deref(),
            Some("partial: unsupported surface HermiteSurf")
        );
        assert_eq!(
            extras.body_recovery.as_deref(),
            Some(crate::ifc::saved_meshes::EXACT_HERMITE_RECOVERY_POLICY)
        );
        let json = serde_json::to_value(extras).expect("serialize extras");
        assert_eq!(json["elementId"], "19800476");
        assert_eq!(json["bodySource"], "partition_element_record_bbox");
        assert_eq!(
            json["bodyRecovery"],
            crate::ifc::saved_meshes::EXACT_HERMITE_RECOVERY_POLICY
        );
        assert_eq!(
            json["savedMeshRefusal"],
            "partial: unsupported surface HermiteSurf"
        );
    }

    fn assert_two_sided_face_set_uses_one_triangle_and_a_material_flag() {
        let shape = SolidShape::TriangulatedFaceSet {
            vertices_feet: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            triangles: vec![BrepTriangle(0, 1, 2)],
        };
        let mesh = solid_mesh(&shape).expect("one face is a display mesh");
        assert!(mesh.double_sided);
        assert_eq!(mesh.triangles, [[0, 1, 2]]);

        let closed = SolidShape::ExtrudedArea(Extrusion {
            width_feet: 1.,
            depth_feet: 1.,
            height_feet: 1.,
            profile_override: None,
        });
        let closed_triangles = solid_mesh(&closed).expect("box mesh").triangles.len();
        for (face_first, items) in [
            (false, vec![closed.clone(), shape.clone()]),
            (true, vec![shape.clone(), closed.clone()]),
        ] {
            let mixed = solid_mesh(&SolidShape::Compound(items)).expect("mixed compound mesh");
            assert!(
                !mixed.double_sided,
                "the closed component must remain single-sided"
            );
            assert_eq!(mixed.triangles.len(), closed_triangles + 2);
            let pair = if face_first {
                &mixed.triangles[..2]
            } else {
                &mixed.triangles[mixed.triangles.len() - 2..]
            };
            assert!(
                pair[0].iter().all(|index| !pair[1].contains(index)),
                "opposite windings need disjoint vertices so their generated normals cannot cancel"
            );
            assert_eq!(
                pair[1].map(|index| mixed.vertices[index as usize]),
                [
                    mixed.vertices[pair[0][0] as usize],
                    mixed.vertices[pair[0][2] as usize],
                    mixed.vertices[pair[0][1] as usize],
                ]
            );
        }
        let all_two_sided = solid_mesh(&SolidShape::Compound(vec![shape.clone(), shape.clone()]))
            .expect("two face sets");
        assert!(all_two_sided.double_sided);
        assert_eq!(all_two_sided.triangles.len(), 2);

        let mut model = IfcModel::default();
        model.materials.push(MaterialInfo {
            name: "Glass mixed material".into(),
            color_packed: Some(0x0000_ffff),
            transparency: Some(0.5),
        });
        model
            .entities
            .push(body_element("19784501", "IFCROOF", shape.clone(), None));
        model.entities.push(body_element(
            "19784502",
            "IFCWINDOW",
            SolidShape::Compound(vec![closed, shape]),
            Some(0),
        ));
        let (doc, _) = build_gltf(&model);
        let node = doc
            .nodes
            .iter()
            .find(|node| {
                node.extras
                    .as_ref()
                    .and_then(|extras| extras.element_id.as_deref())
                    == Some("19784501")
            })
            .expect("element node");
        let primitive = &doc.meshes[node.mesh.expect("element mesh")].primitives[0];
        assert_eq!(
            doc.accessors[primitive.indices.expect("triangle indices")].count,
            3,
            "the GLB stores one triangle, not a reverse-wound copy"
        );
        assert!(
            doc.materials[primitive.material.expect("category material")].double_sided,
            "the material carries the two-sided rendering rule"
        );
        let mixed_node = doc
            .nodes
            .iter()
            .find(|node| {
                node.extras
                    .as_ref()
                    .and_then(|extras| extras.element_id.as_deref())
                    == Some("19784502")
            })
            .expect("mixed element node");
        let mixed_primitive =
            &doc.meshes[mixed_node.mesh.expect("mixed element mesh")].primitives[0];
        assert!(
            doc.materials[0].double_sided,
            "the shared transparent source material stays unchanged"
        );
        let mixed_material = mixed_primitive.material.expect("mixed material");
        assert_ne!(mixed_material, 0, "the mixed body needs a material variant");
        assert!(
            !doc.materials[mixed_material].double_sided,
            "explicit opposite windings must not be drawn twice"
        );
    }

    fn assert_two_sided_material_variants_cover_runs_and_layers() {
        let face_set = |triangles| SolidShape::TriangulatedFaceSet {
            vertices_feet: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]],
            triangles,
        };
        let mut model = IfcModel::default();
        model.materials = vec![
            MaterialInfo {
                name: "Opaque polymer".into(),
                color_packed: Some(0x0000_00ff),
                transparency: Some(0.),
            },
            MaterialInfo {
                name: "Clear polymer".into(),
                color_packed: Some(0x00ff_0000),
                transparency: Some(0.5),
            },
        ];
        model.entities.push(body_element(
            "2001",
            "IFCWINDOW",
            face_set(vec![BrepTriangle(0, 1, 2), BrepTriangle(1, 3, 2)]),
            None,
        ));
        model.part_materials.insert(
            0,
            vec![
                PartRun {
                    triangles: 1,
                    material_index: Some(0),
                },
                PartRun {
                    triangles: 1,
                    material_index: Some(1),
                },
            ],
        );
        model.entities.push(body_element(
            "2002",
            "IFCFURNITURE",
            SolidShape::ExtrudedArea(Extrusion {
                width_feet: 1.,
                depth_feet: 1.,
                height_feet: 1.,
                profile_override: None,
            }),
            Some(0),
        ));
        model.entities.push(body_element(
            "2003",
            "IFCROOF",
            face_set(vec![BrepTriangle(0, 1, 2)]),
            None,
        ));
        model.element_layers.insert(
            2003,
            ElementLayers {
                exterior_normal: [1., 0.],
                layers: vec![LayerBand {
                    width_feet: 1.,
                    color_packed: Some(0x0000_00ff),
                    name: Some("Red layer".into()),
                    transparency: 0.,
                }],
                stacked: false,
                system_family: None,
            },
        );

        let (doc, _) = build_gltf(&model);
        let primitives = |element_id: &str| {
            doc.nodes
                .iter()
                .filter(|node| {
                    node.extras
                        .as_ref()
                        .and_then(|extras| extras.element_id.as_deref())
                        == Some(element_id)
                })
                .flat_map(|node| {
                    doc.meshes[node.mesh.expect("drawable element")]
                        .primitives
                        .iter()
                })
                .collect::<Vec<_>>()
        };

        let part_primitives = primitives("2001");
        assert_eq!(part_primitives.len(), 2);
        let mut spans = part_primitives
            .iter()
            .map(|primitive| {
                let accessor = &doc.accessors[primitive.indices.expect("part indices")];
                (accessor.byte_offset, accessor.count)
            })
            .collect::<Vec<_>>();
        spans.sort_unstable();
        assert_eq!(spans, [(0, 3), (12, 3)]);
        assert!(part_primitives.iter().all(|primitive| {
            doc.materials[primitive.material.expect("part material")].double_sided
        }));
        assert!(!doc.materials[0].double_sided);
        assert!(!doc.materials[1].double_sided);

        let single_primitives = primitives("2002");
        let [single] = single_primitives.as_slice() else {
            panic!("single-sided control primitive");
        };
        assert_eq!(single.material, Some(0));
        assert!(!doc.materials[0].double_sided);

        let layer_primitives = primitives("2003");
        let [layer] = layer_primitives.as_slice() else {
            panic!("one-layer face-set primitive");
        };
        assert_eq!(
            doc.accessors[layer.indices.expect("layer indices")].count,
            3
        );
        assert!(doc.materials[layer.material.expect("layer material")].double_sided);
        let layer_materials = doc
            .materials
            .iter()
            .filter(|material| material.name.as_deref() == Some("Layer ff0000"))
            .collect::<Vec<_>>();
        assert_eq!(layer_materials.len(), 2);
        assert!(
            layer_materials
                .iter()
                .any(|material| !material.double_sided)
        );
        assert!(layer_materials.iter().any(|material| material.double_sided));
    }

    #[test]
    fn the_streaming_writer_writes_the_bytes_write_glb_writes_at_every_remainder() {
        assert_node_extras_carry_body_provenance_and_saved_mesh_refusal();
        assert_two_sided_face_set_uses_one_triangle_and_a_material_flag();
        assert_two_sided_material_variants_cover_runs_and_layers();
        for extra in 0..4 {
            for bin_len in 0..9 {
                let doc = document(extra);
                let bin: Vec<u8> = (1..=bin_len as u8).collect();
                let mut whole = Vec::new();
                write_glb(&doc, &bin, &mut whole);
                assert_eq!(
                    written(&doc, &bin),
                    whole,
                    "json +{extra} bytes, binary of {bin_len}"
                );
            }
        }
    }

    #[test]
    fn the_lengths_and_the_padding_are_the_formats() {
        for extra in 0..4 {
            for bin_len in 0..9 {
                let doc = document(extra);
                let bin = vec![0xAB_u8; bin_len];
                let out = written(&doc, &bin);
                assert_eq!(&out[..4], b"glTF");
                assert_eq!(le(&out[4..8]), 2);
                assert_eq!(le(&out[8..12]), out.len(), "total length");
                let json_len = le(&out[12..16]);
                assert_eq!(json_len % 4, 0);
                assert_eq!(&out[16..20], b"JSON");
                let json = &out[20..20 + json_len];
                let text = std::str::from_utf8(json).expect("JSON chunk is text");
                serde_json::from_str::<serde_json::Value>(text).expect("JSON chunk parses");
                let unpadded = text.trim_end_matches(' ').len();
                assert_eq!(
                    text.len() - unpadded,
                    (4 - unpadded % 4) % 4,
                    "the JSON is padded with spaces to a multiple of four, no more"
                );
                let bin_at = 20 + json_len;
                let bin_len_field = le(&out[bin_at..bin_at + 4]);
                assert_eq!(bin_len_field % 4, 0);
                assert_eq!(&out[bin_at + 4..bin_at + 8], b"BIN\0");
                let chunk = &out[bin_at + 8..];
                assert_eq!(chunk.len(), bin_len_field);
                assert_eq!(&chunk[..bin_len], &bin[..]);
                assert!(
                    chunk[bin_len..].iter().all(|&byte| byte == 0),
                    "the binary chunk is padded with zeros"
                );
            }
        }
    }

    /// A writer that takes `room` bytes and then fails.
    struct Full {
        room: usize,
    }

    impl Write for Full {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.room == 0 {
                return Err(io::Error::other("full"));
            }
            let taken = buf.len().min(self.room);
            self.room -= taken;
            Ok(taken)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_writer_that_fails_anywhere_fails_the_write() {
        let doc = document(1);
        let bin = [7_u8; 5];
        let total = written(&doc, &bin).len();
        for room in [0, 3, 11, 12, 19, 20, total - 9, total - 1] {
            let outcome = write_glb_to(&doc, &bin, &mut Full { room });
            assert!(outcome.is_err(), "a writer full after {room} of {total}");
        }
        assert!(write_glb_to(&doc, &bin, &mut Full { room: total }).is_ok());
    }
}

// `all_transparent_alpha` decides which bodies drawn whole are see-through
// (#2109). The ways it can fail: an element with no material, or with one whose
// transparency was not read, drawn see-through; a door whose frame is opaque
// drawn at its glass's alpha; a part drawn fainter than its own material; and a
// transparency outside 0 to 1, or not a number, taken as read. No I/O.
#[cfg(test)]
mod all_transparent_alpha_tests {
    use super::{MaterialInfo, all_transparent_alpha};

    fn material(transparency: Option<f64>) -> MaterialInfo {
        MaterialInfo {
            name: "Glass".into(),
            color_packed: Some(0x00FF_FFFF),
            transparency,
        }
    }

    #[test]
    fn no_material_keeps_the_category_alpha() {
        let none: [&MaterialInfo; 0] = [];
        assert_eq!(all_transparent_alpha(none), None);
    }

    #[test]
    fn an_unread_transparency_keeps_the_category_alpha() {
        let glass = material(Some(0.7));
        let unread = material(None);
        assert_eq!(all_transparent_alpha([&glass, &unread]), None);
    }

    #[test]
    fn an_opaque_frame_keeps_the_category_alpha() {
        let glass = material(Some(0.9));
        let frame = material(Some(0.0));
        assert_eq!(all_transparent_alpha([&glass, &frame]), None);
    }

    #[test]
    fn the_least_transparent_material_sets_the_alpha() {
        let clear = material(Some(0.9));
        let tinted = material(Some(0.5));
        let alpha = all_transparent_alpha([&clear, &tinted]).expect("both are transparent");
        assert!((alpha - 0.5).abs() < 1e-6, "{alpha}");
    }

    #[test]
    fn a_transparency_outside_zero_to_one_is_not_read() {
        for t in [-0.2, 1.5, f64::NAN, f64::INFINITY] {
            let odd = material(Some(t));
            let glass = material(Some(0.6));
            assert_eq!(all_transparent_alpha([&odd, &glass]), None, "{t}");
        }
    }

    #[test]
    fn a_fully_transparent_material_alone_is_drawn_at_zero() {
        let clear = material(Some(1.0));
        assert_eq!(all_transparent_alpha([&clear]), Some(0.0));
    }
}
