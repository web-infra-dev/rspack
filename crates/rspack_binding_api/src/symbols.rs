//! Symbol registry keys. Constant string references have a static lifetime.
//! Keep shared keys in sync with packages/rspack/src/util/symbols.ts.

pub(crate) const RUST_ERROR_SYMBOL: &str = "rspack.error.rust";
pub(crate) const CIRCULAR_CONNECTION_SYMBOL: &str =
  "rspack.moduleGraphConnection.circularConnection";
pub(crate) const TRANSITIVE_ONLY_SYMBOL: &str = "rspack.moduleGraphConnection.transitiveOnly";
pub(crate) const JS_HELPERS_SYMBOL: &str = "rspack.jsHelpers";
pub(crate) const FILE_SYSTEM_DEPENDENCY_STRING_POOL_SYMBOL: &str =
  "rspack.fileSystemDependencyStringPool";
pub(crate) const FILE_SYSTEM_DEPENDENCY_ARRAY_SYMBOL: &str = "rspack.fileSystemDependencyArray";
