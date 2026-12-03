mod chain;
mod code_filter;
mod content;
mod context;
mod filter;
mod loader;
mod metadata;
mod plugin;
mod runner;
mod scheme;

pub use code_filter::CodeFilter;
pub use content::{
  AdditionalData, Content, DescriptionData, ParseMeta, ParseMetaValue, ResourceData,
};
pub use context::{LoaderContext, LoaderDependencies, State};
pub use filter::LoaderFilter;
pub use loader::{
  DisplayWithSuffix, Loader, LoaderExecutionKind, LoaderItem, ResourceParsedData, parse_resource,
};
pub use metadata::{
  LoaderCacheMetadata, LoaderMetadata, LoaderMetadataList, LoaderParallelOptions,
};
pub use plugin::LoaderRunnerPlugin;
pub use rspack_collections::{Identifiable, Identifier};
pub use runner::{LoaderResult, run_loaders};
pub use scheme::{Scheme, get_scheme};

pub const BUILTIN_LOADER_PREFIX: &str = "builtin:";
pub use chain::LoaderChain;
