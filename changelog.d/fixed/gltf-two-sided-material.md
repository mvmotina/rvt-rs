- **GLB two-sided meshes no longer duplicate every triangle.** Face sets and
  other bodies whose orientation is unknown now keep one index copy and use
  glTF's `doubleSided` material flag, preserving their appearance while
  halving their triangle count and reporting the true surface area. A face set
  mixed with a single-sided solid keeps explicit opposite windings on disjoint
  vertices, so generated vertex normals do not cancel.
