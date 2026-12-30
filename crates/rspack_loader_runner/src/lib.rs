mod code_filter;
mod content;
mod context;
mod filter;
mod loader;
mod loader_request;
mod metadata;
mod plugin;
mod runner;
mod scheme;

pub use code_filter::CodeFilter;
pub use content::{
  AdditionalData, Content, DataUriResource, DescriptionData, FileResource, HttpUriResource,
  ParseMeta, ParseMetaValue, RawResource, ResourceData, ResourceKind,
};
pub use context::{LoaderContext, LoaderDependencies, State};
pub use filter::LoaderFilter;
pub use loader::{
  DisplayWithSuffix, Loader, LoaderExecutionKind, LoaderItem, ResourceParsedData, parse_resource,
};
pub use loader_request::LoaderRequest;
pub use metadata::{LoaderCacheMetadata, LoaderMetadata, LoaderMetadataList};
pub use plugin::LoaderRunnerPlugin;
pub use rspack_collections::Identifier;
pub use runner::{LoaderResult, create_loader_items, run_loaders};
pub use scheme::{Scheme, get_scheme};

pub const BUILTIN_LOADER_PREFIX: &str = "builtin:";
