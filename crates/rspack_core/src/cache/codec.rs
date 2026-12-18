use std::sync::Arc;

use rspack_cacheable::{
  __private::rkyv::{Archive, Deserialize, Serialize, bytecheck::CheckBytes},
  ContextGuard, Deserializer, Serializer, Validator, from_bytes, to_bytes,
};
use rspack_error::Result;
use rspack_paths::{Utf8Path, Utf8PathBuf};

use crate::RuntimeNames;

/// Internal cacheable context for serialization and deserialization
#[derive(Debug, Clone)]
pub(crate) struct Context {
  portable_project_root: Option<Utf8PathBuf>,
  /// The runtime names of the compiler that owns the cache entry.
  runtime_names: Arc<RuntimeNames>,
}

impl rspack_cacheable::CacheableContext for Context {
  fn project_root(&self) -> Option<&Utf8Path> {
    self.portable_project_root.as_deref()
  }
}

/// The runtime names registered in the cacheable context, if any.
pub(crate) fn runtime_names_of<'a>(guard: &'a ContextGuard<'_>) -> Option<&'a Arc<RuntimeNames>> {
  let context: &'a dyn rspack_cacheable::CacheableContext = &**guard;
  let context = (context as &dyn std::any::Any).downcast_ref::<Context>()?;
  Some(&context.runtime_names)
}

/// Cache codec for encoding and decoding cacheable data
///
/// This struct encapsulates the serialization and deserialization logic,
/// automatically passing the project context to rspack_cacheable's to_bytes and from_bytes.
///
/// # Example
///
/// ```ignore
/// let context = CacheCodecContext::new(runtime_names);
/// let codec = CacheCodec::new(portable_project_root, context);
///
/// // Encode data to bytes
/// let bytes = codec.encode(&my_data)?;
///
/// // Decode bytes back to data
/// let my_data: MyType = codec.decode(&bytes)?;
/// ```
#[derive(Debug, Clone)]
pub struct CacheCodec {
  portable_project_root: Option<Utf8PathBuf>,
  context: CacheCodecContext,
}

/// Context passed to cached values while encoding and decoding them.
///
/// A cached [`crate::RuntimeSpec`] stores names, so decoding has to intern them
/// into the runtime names of the compiler that owns the cache entry. Grouping
/// the codec inputs lets them gain more context later without changing the
/// signature of every cache layer.
#[derive(Debug, Clone)]
pub struct CacheCodecContext {
  runtime_names: Arc<RuntimeNames>,
}

impl CacheCodecContext {
  pub fn new(runtime_names: Arc<RuntimeNames>) -> Self {
    Self { runtime_names }
  }

  pub fn runtime_names(&self) -> &Arc<RuntimeNames> {
    &self.runtime_names
  }
}

impl CacheCodec {
  pub fn new(portable_project_root: Option<Utf8PathBuf>, context: CacheCodecContext) -> Self {
    Self {
      portable_project_root,
      context,
    }
  }

  pub fn encode<T>(&self, data: &T) -> Result<Vec<u8>>
  where
    T: for<'a> Serialize<Serializer<'a>>,
  {
    let context = Context {
      portable_project_root: self.portable_project_root.clone(),
      runtime_names: self.context.runtime_names.clone(),
    };
    to_bytes(data, &context).map_err(rspack_error::Error::from_error)
  }

  /// Decodes a cached value; a cached [`crate::RuntimeSpec`] interns its names
  /// into the runtime names of this codec's [`CacheCodecContext`].
  pub fn decode<T>(&self, bytes: &[u8]) -> Result<T>
  where
    T: Archive,
    T::Archived: for<'a> CheckBytes<Validator<'a>> + Deserialize<T, Deserializer>,
  {
    let context = Context {
      portable_project_root: self.portable_project_root.clone(),
      runtime_names: self.context.runtime_names.clone(),
    };
    from_bytes(bytes, &context).map_err(rspack_error::Error::from_error)
  }
}
