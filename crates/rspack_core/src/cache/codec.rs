use std::sync::Arc;

use rspack_cacheable::{
  __private::rkyv::{Archive, Deserialize, Serialize, bytecheck::CheckBytes},
  Deserializer, ProjectRoots, Serializer, Validator, from_bytes, to_bytes,
};
use rspack_error::Result;

use super::ProjectRootTable;

/// Internal cacheable context for serialization
#[derive(Debug, Clone)]
struct Context {
  project_root_table: Option<Arc<ProjectRootTable>>,
}

impl rspack_cacheable::CacheableContext for Context {
  fn project_roots(&self) -> Option<&dyn ProjectRoots> {
    self
      .project_root_table
      .as_deref()
      .map(|table| table as &dyn ProjectRoots)
  }
}

/// Cache codec for encoding and decoding cacheable data
///
/// This struct encapsulates the serialization and deserialization logic,
/// automatically passing the project context to rspack_cacheable's to_bytes and from_bytes.
///
/// # Example
///
/// ```ignore
/// let codec = CacheCodec::new(project_root_table);
///
/// // Encode data to bytes
/// let bytes = codec.encode(&my_data)?;
///
/// // Decode bytes back to data
/// let my_data: MyType = codec.decode(&bytes)?;
/// ```
#[derive(Debug, Clone)]
pub struct CacheCodec {
  context: Context,
}

impl CacheCodec {
  pub fn new(project_root_table: Option<Arc<ProjectRootTable>>) -> Self {
    Self {
      context: Context { project_root_table },
    }
  }

  pub fn encode<T>(&self, data: &T) -> Result<Vec<u8>>
  where
    T: for<'a> Serialize<Serializer<'a>>,
  {
    to_bytes(data, &self.context).map_err(rspack_error::Error::from_error)
  }

  pub fn decode<T>(&self, bytes: &[u8]) -> Result<T>
  where
    T: Archive,
    T::Archived: for<'a> CheckBytes<Validator<'a>> + Deserialize<T, Deserializer>,
  {
    from_bytes(bytes, &self.context).map_err(rspack_error::Error::from_error)
  }
}
