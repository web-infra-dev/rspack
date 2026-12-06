//! Persistent representation for source maps.

use bytes_str::BytesStr;
use rkyv::{
  Place,
  rancor::{Fallible, Source as RkyvSource},
  ser::Writer,
  string::{ArchivedString, StringResolver},
  with::{ArchiveWith, DeserializeWith, Map, SerializeWith},
};
use triomphe::ThinArc;

use crate::{SourceMap, source_map::shared_slice};

/// Source map fields stored without an intermediate JSON representation.
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CacheableSourceMap {
  version: u8,
  #[rkyv(with = Map<AsStr>)]
  file: Option<BytesStr>,
  #[rkyv(with = Map<AsStr>)]
  sources: Vec<BytesStr>,
  #[rkyv(with = Map<Map<AsStr>>)]
  sources_content: Vec<Option<BytesStr>>,
  #[rkyv(with = Map<AsStr>)]
  names: Vec<BytesStr>,
  #[rkyv(with = AsStr)]
  mappings: BytesStr,
  #[rkyv(with = Map<AsStr>)]
  source_root: Option<BytesStr>,
  #[rkyv(with = Map<AsStr>)]
  debug_id: Option<BytesStr>,
  ignore_list: Option<Vec<u32>>,
}

// Archive text as strings so cache validation checks UTF-8 before restoring BytesStr.
struct AsStr;

impl ArchiveWith<BytesStr> for AsStr {
  type Archived = ArchivedString;
  type Resolver = StringResolver;

  fn resolve_with(field: &BytesStr, resolver: Self::Resolver, out: Place<Self::Archived>) {
    ArchivedString::resolve_from_str(field.as_str(), resolver, out);
  }
}

impl<S> SerializeWith<BytesStr, S> for AsStr
where
  S: Writer + Fallible + ?Sized,
  S::Error: RkyvSource,
{
  fn serialize_with(field: &BytesStr, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
    ArchivedString::serialize_from_str(field.as_str(), serializer)
  }
}

impl<D: Fallible + ?Sized> DeserializeWith<ArchivedString, BytesStr, D> for AsStr {
  fn deserialize_with(field: &ArchivedString, _: &mut D) -> Result<BytesStr, D::Error> {
    Ok(BytesStr::from_str_slice(field.as_str()))
  }
}

impl From<&SourceMap> for CacheableSourceMap {
  fn from(map: &SourceMap) -> Self {
    Self {
      version: map.version,
      file: map.file.clone(),
      sources: map.sources().to_vec(),
      sources_content: map.sources_content().to_vec(),
      names: map.names().to_vec(),
      mappings: map.mappings.clone(),
      source_root: map.source_root.clone(),
      debug_id: map.debug_id.clone(),
      ignore_list: map.ignore_list().map(<[u32]>::to_vec),
    }
  }
}

impl From<CacheableSourceMap> for SourceMap {
  fn from(map: CacheableSourceMap) -> Self {
    SourceMap {
      version: map.version,
      file: map.file,
      sources: shared_slice(map.sources.into_iter()),
      sources_content: shared_slice(map.sources_content.into_iter()),
      names: shared_slice(map.names.into_iter()),
      mappings: map.mappings,
      source_root: map.source_root,
      debug_id: map.debug_id,
      ignore_list: map
        .ignore_list
        .map(|items| ThinArc::from_header_and_iter((), items.into_iter())),
    }
  }
}
