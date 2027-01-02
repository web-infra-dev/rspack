use rkyv::{
  Archive, Archived, Deserialize, Place, Resolver, Serialize,
  rancor::Fallible,
  ser::{Allocator, Writer},
  with::{ArchiveWith, DeserializeWith, SerializeWith},
};
use rspack_sources::{
  BoxSource, CachedSource, ConcatSource, SourceExt, SourceMap,
  cacheable::{
    ArchivedCacheableSource, CacheableSource, CacheableSourceMap, from_cacheable, to_cacheable,
  },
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
    // Restore wrappers directly so a concatenation does not need temporary
    // vectors of owned cache nodes and boxed children.
    match field {
      ArchivedCacheableSource::Cached { inner } => {
        let source: BoxSource = Self::deserialize_with(inner.as_ref(), deserializer)?;
        Ok(CachedSource::new(source).boxed())
      }
      ArchivedCacheableSource::Concat { children } => {
        let mut concat = ConcatSource::default();
        for child in children.iter() {
          let source: BoxSource = Self::deserialize_with(child, deserializer)?;
          concat.add(source);
        }
        Ok(concat.boxed())
      }
      _ => Ok(from_cacheable(field.deserialize(deserializer)?)),
    }
  }
}

impl AsConverter<SourceMap> for CacheableSourceMap {
  fn serialize(map: &SourceMap, _: &ContextGuard) -> Result<Self> {
    Ok(map.into())
  }

  fn deserialize(self, _: &ContextGuard) -> Result<SourceMap> {
    Ok(self.into())
  }
}
