//! Source map data, Base64 VLQ mappings, and JSON serialization.

#[cfg(feature = "rspack_cacheable")]
pub mod cacheable;
mod decoder;
mod encoder;
mod error;
mod json;
mod mapping;
mod source_map;

pub use encoder::{MappingsEncoder, encode_mappings};
pub use error::{Error, Result};
pub use json::SourceMapJson;
pub use mapping::{Mapping, OriginalLocation};
pub use source_map::{SourceMap, decode_mappings};
