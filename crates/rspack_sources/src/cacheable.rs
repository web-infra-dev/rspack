//! Cacheable source types for serialization/deserialization.
#![allow(missing_docs)]

use bytes_str::BytesStr;
use rkyv::{
  Archive, Place,
  rancor::{Fallible, Infallible, ResultExt, Source as RkyvSource},
  ser::{Allocator, Writer},
  string::{ArchivedString, StringResolver},
  vec::{ArchivedVec, VecResolver},
  with::{ArchiveWith, DeserializeWith, Map, SerializeWith},
};
use triomphe::ThinArc;

use crate::{
  BoxSource, CachedSource, ConcatSource, DevToolCodeSource, DevToolMapSource, OriginalSource,
  RawBufferSource, RawStringSource, ReplaceSource, ReplacementEnforce, Source, SourceExt,
  SourceMap, SourceMapSource, SourceMapSourceOptions,
  mappings::{Mapping, MappingSlice, Mappings},
  source::{SourceMapFields, shared_slice},
};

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
  #[rkyv(with = Map<AsMappingSlice>)]
  mappings: Option<MappingSlice>,
  #[rkyv(with = Map<AsStr>)]
  source_root: Option<BytesStr>,
  #[rkyv(with = Map<AsStr>)]
  debug_id: Option<BytesStr>,
  ignore_list: Option<Vec<u32>>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CacheableDevToolMap {
  map: CacheableSourceMap,
  #[rkyv(with = AsStr)]
  mappings: BytesStr,
}

// Archive the mapping array directly, sharing it until the cache writer runs.
struct AsMappingSlice;

impl ArchiveWith<MappingSlice> for AsMappingSlice {
  type Archived = ArchivedVec<<Mapping as Archive>::Archived>;
  type Resolver = VecResolver;

  fn resolve_with(field: &MappingSlice, resolver: Self::Resolver, out: Place<Self::Archived>) {
    ArchivedVec::resolve_from_len(field.slice.len(), resolver, out);
  }
}

impl<S> SerializeWith<MappingSlice, S> for AsMappingSlice
where
  S: Writer + Allocator + Fallible + ?Sized,
{
  fn serialize_with(field: &MappingSlice, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
    ArchivedVec::serialize_from_slice(&field.slice, serializer)
  }
}

impl<D> DeserializeWith<ArchivedVec<<Mapping as Archive>::Archived>, MappingSlice, D>
  for AsMappingSlice
where
  D: Fallible + ?Sized,
{
  fn deserialize_with(
    field: &ArchivedVec<<Mapping as Archive>::Archived>,
    _: &mut D,
  ) -> Result<MappingSlice, D::Error> {
    Ok(ThinArc::from_header_and_iter(
      (),
      field
        .iter()
        .map(|mapping| rkyv::deserialize::<Mapping, Infallible>(mapping).always_ok()),
    ))
  }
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

impl CacheableSourceMap {
  fn from_parts(fields: &SourceMapFields, mappings: Option<MappingSlice>) -> Self {
    Self {
      version: fields.version,
      file: fields.file.clone(),
      sources: fields.sources().to_vec(),
      sources_content: fields.sources_content().to_vec(),
      names: fields.names().to_vec(),
      mappings,
      source_root: fields.source_root.clone(),
      debug_id: fields.debug_id.clone(),
      ignore_list: fields.ignore_list().map(<[u32]>::to_vec),
    }
  }

  fn into_parts(self) -> (SourceMapFields, Option<MappingSlice>) {
    let fields = SourceMapFields {
      version: self.version,
      file: self.file,
      sources: shared_slice(self.sources.into_iter()),
      sources_content: shared_slice(self.sources_content.into_iter()),
      names: shared_slice(self.names.into_iter()),
      source_root: self.source_root,
      debug_id: self.debug_id,
      ignore_list: self
        .ignore_list
        .map(|items| ThinArc::from_header_and_iter((), items.into_iter())),
    };
    (fields, self.mappings)
  }
}

impl From<&SourceMap> for CacheableSourceMap {
  fn from(map: &SourceMap) -> Self {
    Self::from_parts(&map.fields, map.mappings.entries.clone())
  }
}

impl From<CacheableSourceMap> for SourceMap {
  fn from(map: CacheableSourceMap) -> Self {
    let (fields, mappings) = map.into_parts();
    SourceMap {
      fields,
      mappings: Mappings { entries: mappings },
    }
  }
}

/// Serializable representation of a [`Replacement`](crate::Replacement).
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CacheableReplacement {
  /// Start offset.
  pub start: u32,
  /// End offset.
  pub end: u32,
  /// Replacement content.
  pub content: String,
  /// Replacement name.
  pub name: Option<String>,
  /// Enforce order: 0 = Pre, 1 = Normal, 2 = Post.
  pub enforce: u8,
}

/// Serializable representation of a [`BoxSource`].
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
#[rkyv(serialize_bounds(
  __S: rkyv::ser::Writer + rkyv::ser::Allocator + rkyv::rancor::Fallible
))]
#[rkyv(deserialize_bounds(
  __D: rkyv::rancor::Fallible<Error: rkyv::rancor::Source>
))]
#[rkyv(bytecheck(bounds(
  __C: rkyv::validation::ArchiveContext + rkyv::rancor::Fallible
)))]
pub enum CacheableSource {
  /// [`RawBufferSource`]
  RawBuffer {
    /// The raw buffer.
    buffer: Vec<u8>,
  },
  /// [`RawStringSource`]
  RawString {
    /// The string value.
    value: String,
  },
  /// [`OriginalSource`]
  Original {
    /// The source value.
    value: String,
    /// The source name.
    name: String,
  },
  /// [`SourceMapSource`]
  SourceMap {
    /// The source value.
    value: String,
    /// The source name.
    name: String,
    /// The source map.
    source_map: Box<CacheableSourceMap>,
    /// The optional original source.
    original_source: Option<String>,
    /// The optional inner source map.
    inner_source_map: Option<Box<CacheableSourceMap>>,
    /// Whether to remove the original source.
    remove_original_source: bool,
  },
  /// [`ConcatSource`]
  Concat {
    /// Child sources.
    #[rkyv(omit_bounds)]
    children: Vec<CacheableSource>,
  },
  /// [`ReplaceSource`]
  Replace {
    /// The inner source.
    #[rkyv(omit_bounds)]
    inner: Box<CacheableSource>,
    /// The replacements.
    replacements: Vec<CacheableReplacement>,
  },
  /// [`CachedSource`]
  Cached {
    /// The inner source.
    #[rkyv(omit_bounds)]
    inner: Box<CacheableSource>,
  },
  /// [`DevToolMapSource`], preserving every field, including omitted empty arrays.
  DevToolMap {
    /// Keep map metadata from enlarging every cached source node.
    map: Box<CacheableDevToolMap>,
  },
  /// [`DevToolCodeSource`], preserving the shared code and appended comment.
  DevToolCode {
    #[rkyv(omit_bounds)]
    inner: Box<CacheableSource>,
    suffix: String,
  },
}

/// Convert a [`Source`] trait object into a serializable [`CacheableSource`].
pub fn to_cacheable(source: &dyn Source) -> CacheableSource {
  if let Some(s) = source.as_any().downcast_ref::<DevToolMapSource>() {
    let (fields, mappings) = s.parts();
    return CacheableSource::DevToolMap {
      map: Box::new(CacheableDevToolMap {
        map: CacheableSourceMap::from_parts(fields, None),
        mappings: mappings.clone(),
      }),
    };
  }
  if let Some(s) = source.as_any().downcast_ref::<DevToolCodeSource>() {
    return CacheableSource::DevToolCode {
      inner: Box::new(to_cacheable(s.inner().as_ref())),
      suffix: s.suffix().source().into_string_lossy().into_owned(),
    };
  }
  if let Some(s) = source.as_any().downcast_ref::<CachedSource>() {
    return CacheableSource::Cached {
      inner: Box::new(to_cacheable(s.inner().as_ref())),
    };
  }

  if let Some(s) = source.as_any().downcast_ref::<OriginalSource>() {
    return CacheableSource::Original {
      value: s.value().to_string(),
      name: s.name().to_string(),
    };
  }

  if let Some(s) = source.as_any().downcast_ref::<RawStringSource>() {
    return CacheableSource::RawString {
      value: s.source().into_string_lossy().into_owned(),
    };
  }

  if let Some(s) = source.as_any().downcast_ref::<RawBufferSource>() {
    return CacheableSource::RawBuffer {
      buffer: s.buffer().into_owned(),
    };
  }

  if let Some(s) = source.as_any().downcast_ref::<SourceMapSource>() {
    return CacheableSource::SourceMap {
      value: s.value().to_string(),
      name: s.name().to_string(),
      source_map: Box::new(s.source_map().into()),
      original_source: s.original_source().map(|v| v.to_string()),
      inner_source_map: s.inner_source_map().map(|map| Box::new(map.into())),
      remove_original_source: s.remove_original_source(),
    };
  }

  if let Some(s) = source.as_any().downcast_ref::<ConcatSource>() {
    return CacheableSource::Concat {
      children: s
        .children()
        .iter()
        .map(|c| to_cacheable(c.as_ref()))
        .collect(),
    };
  }

  if let Some(s) = source.as_any().downcast_ref::<ReplaceSource>() {
    let replacements = s
      .replacements()
      .iter()
      .map(|r| CacheableReplacement {
        start: r.start(),
        end: r.end(),
        content: r.content().to_string(),
        name: r.name().map(|n| n.to_string()),
        enforce: match r.enforce() {
          ReplacementEnforce::Pre => 0,
          ReplacementEnforce::Normal => 1,
          ReplacementEnforce::Post => 2,
        },
      })
      .collect();
    return CacheableSource::Replace {
      inner: Box::new(to_cacheable(s.inner().as_ref())),
      replacements,
    };
  }

  panic!(
    "Unexpected source type in persistent cache serialization. All BoxSource instances should be one of the known rspack_sources types."
  )
}

/// Convert a [`CacheableSource`] back into a [`BoxSource`].
pub fn from_cacheable(cacheable: CacheableSource) -> BoxSource {
  match cacheable {
    CacheableSource::DevToolMap { map } => {
      let (fields, _) = map.map.into_parts();
      DevToolMapSource::from_parts(fields, map.mappings).boxed()
    }
    CacheableSource::DevToolCode { inner, suffix } => DevToolCodeSource::new(
      from_cacheable(*inner),
      RawStringSource::from(suffix).boxed(),
    )
    .boxed(),
    CacheableSource::RawBuffer { buffer } => RawBufferSource::from(buffer).boxed(),
    CacheableSource::RawString { value } => RawStringSource::from(value).boxed(),
    CacheableSource::Original { value, name } => OriginalSource::new(value, name).boxed(),
    CacheableSource::SourceMap {
      value,
      name,
      source_map,
      original_source,
      inner_source_map,
      remove_original_source,
    } => SourceMapSource::new(SourceMapSourceOptions {
      value,
      name,
      source_map: (*source_map).into(),
      original_source: original_source.map(|s| s.into()),
      inner_source_map: inner_source_map.map(|map| (*map).into()),
      remove_original_source,
    })
    .boxed(),
    CacheableSource::Concat { children } => {
      let children: Vec<BoxSource> = children.into_iter().map(from_cacheable).collect();
      ConcatSource::new(children).boxed()
    }
    CacheableSource::Replace {
      inner,
      replacements,
    } => {
      let inner = from_cacheable(*inner);
      let mut source = ReplaceSource::new(inner);
      for r in replacements {
        let enforce = match r.enforce {
          0 => ReplacementEnforce::Pre,
          1 => ReplacementEnforce::Normal,
          2 => ReplacementEnforce::Post,
          _ => {
            panic!("Invalid enforce value in cached replacement: {}", r.enforce)
          }
        };
        source.replace_with_enforce(r.start, r.end, r.content, r.name, enforce);
      }
      source.boxed()
    }
    CacheableSource::Cached { inner } => CachedSource::new(from_cacheable(*inner)).boxed(),
  }
}
