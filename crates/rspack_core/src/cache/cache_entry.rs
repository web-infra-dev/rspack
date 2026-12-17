use rspack_cacheable::{
  cacheable,
  with::{As, AsPreset},
};
use rspack_sources::{
  BoxSource, SourceMap,
  cacheable::{AsStr, BytesStr, CacheableSourceMap, SourceMapInput},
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
  // Only the indexed form depends on the current input to restore sourcesContent.
  Indexed {
    #[cacheable(with=AsStr)]
    code: BytesStr,
    map: Box<CachedSourceMapDevToolPluginEntry>,
    input_hash: u64,
    banner: Option<String>,
  },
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
  #[cacheable(with=As<CacheableSourceMap>)]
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
