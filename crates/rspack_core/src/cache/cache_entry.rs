use rspack_cacheable::{
  cacheable,
  with::{As, AsPreset, AsSharedStr},
};
use rspack_sources::{
  BoxSource, Source, SourceExt, SourceMap, SourceMapSource,
  cacheable::{BytesStr, CacheableSourceMap, SourceMapInput},
};

#[cacheable]
#[derive(Debug)]
pub struct CachedMinimizeEntry {
  pub source: CachedMinimizeSource,
  pub extracted_comments: Option<CachedExtractedComments>,
}

#[cacheable]
#[derive(Debug)]
pub enum CachedMinimizeSource {
  Source(#[cacheable(with=AsPreset)] BoxSource),
  // Keep the full-source path small, including all memory-only entries.
  Indexed(Box<IndexedMinimizeSource>),
}

#[cacheable]
#[derive(Debug)]
pub struct IndexedMinimizeSource {
  #[cacheable(with=AsSharedStr)]
  code: BytesStr,
  map: CachedSourceMapDevToolPluginEntry,
  input_hash: u64,
  banner: Option<String>,
}

impl CachedMinimizeSource {
  pub fn indexed(
    original: &dyn Source,
    source: &SourceMapSource,
    banner: Option<&str>,
  ) -> Option<Self> {
    let map = source.source_map();
    if map.sources_content().is_empty() {
      return None;
    }
    let input = SourceMapInput::from_source(original, true);
    let map = CachedSourceMapDevToolPluginEntry::new(&input, map, true, false)?;
    Some(Self::Indexed(Box::new(IndexedMinimizeSource {
      code: source.shared_value().clone(),
      map,
      input_hash: input.hash,
      banner: banner.map(str::to_owned),
    })))
  }

  pub fn restore(
    &self,
    original: &dyn Source,
    filename: &str,
  ) -> Option<(BoxSource, Option<&str>)> {
    match self {
      Self::Source(source) => Some((source.clone(), None)),
      Self::Indexed(entry) => {
        // The minimizer key covers JS bytes. Indices require the same input graph.
        let input = SourceMapInput::from_source(original, true);
        if input.hash != entry.input_hash {
          return None;
        }
        let map = entry.map.restore(&input)?;
        let source = SourceMapSource::from_shared(entry.code.clone(), filename, map);
        Some((source.boxed(), entry.banner.as_deref()))
      }
    }
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct CachedExtractedComments {
  #[cacheable(with=AsPreset)]
  pub source: BoxSource,
  pub comments_file_name: String,
}

#[cacheable]
#[derive(Debug)]
pub struct CachedSourceMapDevToolPluginEntry {
  #[cacheable(with=As<CacheableSourceMap<AsSharedStr>>)]
  map: SourceMap,
  content_indices: Vec<u32>,
}

impl CachedSourceMapDevToolPluginEntry {
  pub fn new(
    input: &SourceMapInput,
    map: &SourceMap,
    persistent: bool,
    no_sources: bool,
  ) -> Option<Self> {
    let mut map = map.clone();
    let content_indices = if persistent && !no_sources && !map.sources_content().is_empty() {
      input.content_indices(&map)?
    } else {
      Vec::new()
    };
    if persistent || no_sources {
      map.set_sources_content(Vec::new());
      // Metadata sliced from a parsed JSON buffer can otherwise retain all the omitted text.
      map.shrink_to_fit();
    }
    Some(Self {
      map,
      content_indices,
    })
  }

  pub fn restore(&self, input: &SourceMapInput) -> Option<SourceMap> {
    let mut map = self.map.clone();
    if !self.content_indices.is_empty() {
      input.restore_contents(&mut map, &self.content_indices)?;
    }
    Some(map)
  }
}
