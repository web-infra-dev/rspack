use rkyv::{
  Archive, Archived, Deserialize, Place, Resolver, Serialize,
  de::Pooling,
  rancor::Fallible,
  ser::{Allocator, Writer},
  string::ArchivedString,
  with::{ArchiveWith, DeserializeWith, SerializeWith},
};
use rspack_sources::{
  BoxSource, SourceMap,
  cacheable::{AsStr, BytesStr, CacheableSource, CacheableSourceMap, from_cacheable, to_cacheable},
};

use super::AsPreset;
use crate::{ContextGuard, Error, Result, with::AsConverter};

pub struct InnerResolver {
  source: CacheableSource,
  resolver: Resolver<CacheableSource>,
}

impl ArchiveWith<BoxSource> for AsPreset {
  type Archived = Archived<CacheableSource>;
  type Resolver = InnerResolver;

  #[inline]
  fn resolve_with(_field: &BoxSource, resolver: Self::Resolver, out: Place<Self::Archived>) {
    let InnerResolver { source, resolver } = resolver;
    source.resolve(resolver, out)
  }
}

impl<S> SerializeWith<BoxSource, S> for AsPreset
where
  S: Fallible<Error = Error> + Allocator + Writer,
{
  fn serialize_with(field: &BoxSource, serializer: &mut S) -> Result<Self::Resolver> {
    let source = to_cacheable(field.as_ref());
    Ok(InnerResolver {
      resolver: source.serialize(serializer)?,
      source,
    })
  }
}

impl<D> DeserializeWith<Archived<CacheableSource>, BoxSource, D> for AsPreset
where
  D: Fallible<Error = Error>,
{
  fn deserialize_with(
    field: &Archived<CacheableSource>,
    deserializer: &mut D,
  ) -> Result<BoxSource> {
    let cacheable: CacheableSource = field.deserialize(deserializer)?;
    Ok(from_cacheable(cacheable))
  }
}

/// Only opt in large, immutable payloads. Metadata keeps its own storage.
pub struct AsSharedStr;

impl ArchiveWith<BytesStr> for AsSharedStr {
  type Archived = ArchivedString;
  type Resolver = <AsStr as ArchiveWith<BytesStr>>::Resolver;

  fn resolve_with(field: &BytesStr, resolver: Self::Resolver, out: Place<Self::Archived>) {
    AsStr::resolve_with(field, resolver, out);
  }
}

impl<S: Fallible<Error = Error> + Writer + ?Sized> SerializeWith<BytesStr, S> for AsSharedStr {
  fn serialize_with(field: &BytesStr, serializer: &mut S) -> Result<Self::Resolver> {
    AsStr::serialize_with(field, serializer)
  }
}

impl<D: Fallible<Error = Error> + Pooling + ?Sized> DeserializeWith<ArchivedString, BytesStr, D>
  for AsSharedStr
{
  fn deserialize_with(field: &ArchivedString, de: &mut D) -> Result<BytesStr> {
    let text = field.as_str();
    if text.len() >= crate::deserialize::MIN_SHARED_LEN
      && let Some(archive) = ContextGuard::pooling_guard(de)?.archive
      // Bound the storage retained by a single surviving field to 4x its length.
      && text.len() >= archive.len().div_ceil(4)
    {
      let bytes = archive.slice_ref(text.as_bytes());
      // SAFETY: the slice is exactly the validated UTF-8 string above.
      return Ok(unsafe { BytesStr::from_utf8_unchecked(bytes) });
    }
    Ok(BytesStr::from_str_slice(text))
  }
}

impl<M> AsConverter<SourceMap> for CacheableSourceMap<M> {
  fn serialize(map: &SourceMap, _: &ContextGuard) -> Result<Self> {
    Ok(map.into())
  }

  fn deserialize(self, _: &ContextGuard) -> Result<SourceMap> {
    Ok(self.into())
  }
}
