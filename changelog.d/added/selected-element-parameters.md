- **Read selected elements' saved parameters without a full model walk:**
  `rvt-elements --element-id ID` is repeatable and returns a versioned JSON
  map of the requested elements' instance and inherited type parameters. The
  command accepts the shared `--large-model`, `--max-stream-bytes` and
  `--max-inflate-bytes` limits for large project files.
