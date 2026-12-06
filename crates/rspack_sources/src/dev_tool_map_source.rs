use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
  sync::Arc,
};

use rspack_sourcemap::SourceMapJson;

use crate::{
  MapOptions, Source, SourceMap, SourceValue,
  helpers::{Chunks, RawRopeChunks, StreamChunks},
};

/// A complete external source map JSON asset emitted by DevTool. Retains its
/// original SourceMap instead of another complete JSON string.
///
/// Content APIs serialize on demand; streaming APIs borrow fragments without
/// flattening the JSON asset. RCH wraps edited JSON in ReplaceSource without retaining a flat string.
/// The JSON asset itself has no source map.
#[derive(Clone)]
#[cfg_attr(feature = "allocative", derive(rspack_allocative::Allocative))]
pub struct DevToolMapSource(Arc<SourceMapJson>);

impl DevToolMapSource {
  /// Create a JSON source map asset.
  pub fn new(map: SourceMap) -> Self {
    Self(Arc::new(SourceMapJson::new(map)))
  }

  pub(crate) fn original_map(&self) -> &SourceMap {
    self.0.map()
  }
}

impl Source for DevToolMapSource {
  fn mapped(&self) -> bool {
    false
  }

  fn source(&self) -> SourceValue<'_> {
    SourceValue::String(Cow::Owned(self.0.to_json()))
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    self.0.for_each_fragment(on_chunk);
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    Cow::Owned(self.0.to_json().into_bytes())
  }

  fn size(&self) -> usize {
    self.0.size()
  }

  fn map(&self, _: &MapOptions) -> Option<SourceMap> {
    None
  }

  fn to_writer(&self, writer: &mut dyn Write) -> io::Result<()> {
    self.0.write_json(writer)
  }
}

impl PartialEq for DevToolMapSource {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
  }
}
impl Eq for DevToolMapSource {}

impl Hash for DevToolMapSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    "DevToolMapSource".hash(state);
    self.0.hash(state);
  }
}

impl std::fmt::Debug for DevToolMapSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("DevToolMapSource")
      .field("size", &self.size())
      .field("sources", &self.original_map().sources().len())
      .finish()
  }
}

impl StreamChunks for DevToolMapSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(RawRopeChunks(self))
  }
}
