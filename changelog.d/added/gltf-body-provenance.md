- **Expose Revit identity and body provenance in glTF:** drawable nodes now
  carry `elementId`, `bodySource`, `bodyRecovery` and `savedMeshRefusal`
  extras beside their IFC type, so viewers can preserve element picking
  through LOD batching and distinguish qualified recovery from an explicit
  fallback body.
