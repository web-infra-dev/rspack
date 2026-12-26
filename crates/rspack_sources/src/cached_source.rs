use std::{
  borrow::Cow,
  cell::OnceCell,
  hash::{Hash, Hasher},
  sync::{Arc, OnceLock},
};

use rustc_hash::FxHasher;

use crate::{
  BoxSource, MapOptions, Mapping, RawBufferSource, Source, SourceExt, SourceMap,
  encoder::{FullEncoderState, LineMappingEnd, MappingsEncoder, create_encoder},
  helpers::{
    Chunks, GeneratedInfo, OnChunk, OnName, OnSource, StreamChunks, TextSpan, collect_source_map,
    stream_chunks_of_raw_rope, stream_chunks_of_source_map,
  },
  source::SourceValue,
};

#[derive(Default)]
struct CachedData {
  hash: OnceLock<u64>,
  size: OnceLock<usize>,
  is_ascii: OnceLock<bool>,
  chunks: OnceLock<Box<[&'static str]>>,
  column_map: MapCache<FullEncoderState, GeneratedInfo>,
  line_only_map: MapCache<LineMappingEnd, Option<u32>>,
}

// An initialized cache can contain None for an unmapped source. The encoder
// state is optional because direct Source::map results were not encoded here.
type MapCache<State, TextEnd> = OnceLock<Option<Box<CachedMap<State, TextEnd>>>>;

struct CachedMap<State, TextEnd> {
  map: SourceMap,
  encoder_state: Option<State>,
  text_end: OnceLock<TextEnd>,
}

impl<State, TextEnd> CachedMap<State, TextEnd> {
  fn new(map: SourceMap, encoder_state: Option<State>) -> Box<Self> {
    Box::new(Self {
      map,
      encoder_state,
      text_end: OnceLock::new(),
    })
  }
}

/// It tries to reused cached results from other methods to avoid calculations,
/// usually used after modify is finished.
///
/// - [webpack-sources docs](https://github.com/webpack/webpack-sources/#cachedsource).
///
/// ```
/// use rspack_sources::{
///   BoxSource, CachedSource, ConcatSource, MapOptions, OriginalSource, RawStringSource, Source,
///   SourceExt, SourceMap,
/// };
///
/// let mut concat = ConcatSource::new([
///   RawStringSource::from("Hello World\n".to_string()).boxed(),
///   OriginalSource::new(
///     "console.log('test');\nconsole.log('test2');\n",
///     "console.js",
///   )
///   .boxed(),
/// ]);
/// concat.add(OriginalSource::new("Hello2\n", "hello.md"));
///
/// let cached = CachedSource::new(concat);
///
/// assert_eq!(
///   cached.source().into_string_lossy(),
///   "Hello World\nconsole.log('test');\nconsole.log('test2');\nHello2\n"
/// );
/// // second time will be fast.
/// assert_eq!(
///   cached.source().into_string_lossy(),
///   "Hello World\nconsole.log('test');\nconsole.log('test2');\nHello2\n"
/// );
/// ```
pub struct CachedSource {
  inner: BoxSource,
  cache: Arc<CachedData>,
}

impl CachedSource {
  /// Create a [CachedSource] with the original [Source].
  pub fn new<T: SourceExt>(inner: T) -> Self {
    let box_source = inner.boxed();
    // Check if it's already a BoxSource containing a CachedSource
    if let Some(cached_source) = box_source.as_ref().as_any().downcast_ref::<CachedSource>() {
      return cached_source.clone();
    }

    Self {
      inner: box_source,
      cache: Arc::new(CachedData::default()),
    }
  }

  /// Get the inner source.
  pub fn inner(&self) -> &BoxSource {
    &self.inner
  }

  fn get_or_init_chunks(&self) -> &[&str] {
    self.cache.chunks.get_or_init(|| {
      let mut chunks = Vec::new();
      self.inner.rope(&mut |chunk| {
        chunks.push(chunk);
      });
      let chunks = chunks.into_boxed_slice();
      #[allow(unsafe_code)]
      // SAFETY: CachedSource guarantees that the underlying source outlives the cache,
      // so transmuting Box<[&str]> to Box<[&'static str]> is safe in this context.
      // The boxed slice retains only the used references instead of Vec's spare capacity.
      unsafe {
        std::mem::transmute::<Box<[&str]>, Box<[&'static str]>>(chunks)
      }
    })
  }

  fn is_ascii(&self) -> bool {
    *self.cache.is_ascii.get_or_init(|| {
      if let Some(chunks) = self.cache.chunks.get() {
        return chunks.iter().all(|chunk| chunk.is_ascii());
      }
      let mut is_ascii = true;
      self.inner.rope(&mut |chunk| is_ascii &= chunk.is_ascii());
      is_ascii
    })
  }

  pub(crate) fn column_map_for_concat(
    &self,
    options: &MapOptions,
  ) -> Option<(&SourceMap, &FullEncoderState, &GeneratedInfo)> {
    let cached = self.cache.column_map.get()?.as_ref()?;
    let encoder_state = cached.encoder_state.as_ref()?;
    // Replay is bounded by the actual UTF-16 text end, not the final
    // mapping or the position reported by a previous transform.
    let text_end = cached
      .text_end
      .get_or_init(|| stream_chunks_of_raw_rope(self.inner.as_ref(), options, &mut |_, _| {}));
    if (encoder_state.generated_line, encoder_state.generated_column)
      >= (text_end.generated_line, text_end.generated_column)
    {
      return None;
    }
    Some((&cached.map, encoder_state, text_end))
  }

  pub(crate) fn line_map_for_concat(&self) -> Option<(&SourceMap, &LineMappingEnd, u32)> {
    let cached = self.cache.line_only_map.get()?.as_ref()?;
    let end = cached.encoder_state.as_ref()?;
    // Transforms may report an end different from the actual text. Count
    // newlines once and enforce the same last-line bound as normal replay.
    let newlines = (*cached.text_end.get_or_init(|| {
      let mut count = 0;
      let mut has_tail = false;
      self.inner.rope(&mut |chunk| {
        if !chunk.is_empty() {
          count += memchr::memchr_iter(b'\n', chunk.as_bytes()).count() as u32;
          has_tail = !chunk.ends_with('\n');
        }
      });
      (end.generated_line <= count + u32::from(has_tail)).then_some(count)
    }))?;
    Some((&cached.map, end, newlines))
  }
}

impl Source for CachedSource {
  fn mapped(&self) -> bool {
    self.inner.mapped()
  }

  fn source(&self) -> SourceValue<'_> {
    // Check if it's a RawBufferSource containing a CachedSource
    if let Some(buffer_source) = self
      .inner
      .as_ref()
      .as_any()
      .downcast_ref::<RawBufferSource>()
    {
      return buffer_source.source();
    }

    let chunks = self.get_or_init_chunks();
    if let [chunk] = chunks {
      return SourceValue::String(Cow::Borrowed(chunk));
    }

    let mut string = String::with_capacity(self.size());
    if self.cache.is_ascii.get().is_none() {
      let mut is_ascii = true;
      for chunk in chunks {
        if is_ascii {
          is_ascii = chunk.is_ascii();
        }
        string.push_str(chunk);
      }
      let _ = self.cache.is_ascii.set(is_ascii);
    } else {
      for chunk in chunks {
        string.push_str(chunk);
      }
    }
    SourceValue::String(Cow::Owned(string))
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    let chunks = self.get_or_init_chunks();
    chunks.iter().for_each(|chunk| on_chunk(chunk));
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    self.inner.buffer()
  }

  fn size(&self) -> usize {
    *self.cache.size.get_or_init(|| {
      if let Some(chunks) = self.cache.chunks.get() {
        return chunks.iter().fold(0, |acc, chunk| acc + chunk.len());
      }
      self.inner.size()
    })
  }

  fn map(&self, options: &MapOptions) -> Option<SourceMap> {
    fn get_or_init_map<State, TextEnd>(
      cache: &MapCache<State, TextEnd>,
      source: &dyn Source,
      options: &MapOptions,
    ) -> Option<SourceMap> {
      cache
        .get_or_init(|| source.map(options).map(|map| CachedMap::new(map, None)))
        .as_ref()
        .map(|cached| cached.map.as_borrowed())
    }

    if options.columns {
      get_or_init_map(&self.cache.column_map, self.inner.as_ref(), options)
    } else {
      get_or_init_map(&self.cache.line_only_map, self.inner.as_ref(), options)
    }
  }

  fn to_writer(&self, writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    self.inner.to_writer(writer)
  }
}

struct CachedSourceChunks<'source> {
  cache_source: &'source CachedSource,
  chunks: OnceCell<Box<dyn Chunks<'source> + 'source>>,
  source: OnceCell<Cow<'source, str>>,
}

impl<'source> CachedSourceChunks<'source> {
  fn new(cache_source: &'source CachedSource) -> Self {
    Self {
      cache_source,
      chunks: OnceCell::new(),
      source: OnceCell::new(),
    }
  }

  fn get_or_init_chunks(&self) -> &dyn Chunks<'source> {
    self
      .chunks
      .get_or_init(|| self.cache_source.inner.stream_chunks())
      .as_ref()
  }

  fn get_or_init_source(&self) -> TextSpan<'_> {
    let source = self
      .source
      .get_or_init(|| self.cache_source.source().into_string_lossy());
    let is_ascii = self.cache_source.is_ascii();
    TextSpan::with_known(source.as_ref(), is_ascii)
  }

  fn stream_and_cache<'chunk>(
    &'chunk self,
    options: &MapOptions,
    on_chunk: OnChunk<'_, 'chunk>,
    on_source: OnSource<'_>,
    on_name: OnName<'_>,
  ) -> GeneratedInfo {
    let cache = &self.cache_source.cache;
    let mut bounds = MappingBounds::default();
    let mut encoder = create_encoder(options.columns);
    let (generated_info, map) =
      collect_source_map(&mut encoder, |encoder, record_source, record_name| {
        self.get_or_init_chunks().stream(
          options,
          &mut |chunk, mut mapping| {
            if options.columns {
              bounds.record(&mapping);
            } else if let Some(original) = &mut mapping.original {
              original.name_index = None;
            }
            encoder.encode(&mapping);
            on_chunk(chunk, mapping);
          },
          &mut |index, source, content| {
            record_source(index, source, content);
            on_source(index, source, content);
          },
          &mut |index, name| {
            if options.columns {
              record_name(index, name);
              on_name(index, name);
            }
          },
        )
      });
    match encoder {
      MappingsEncoder::Full(encoder) => {
        cache.column_map.get_or_init(|| {
          map.map(|map| {
            let state = bounds.can_splice(&map).then(|| encoder.into_state());
            CachedMap::new(map, state)
          })
        });
      }
      MappingsEncoder::LinesOnly(encoder) => {
        cache.line_only_map.get_or_init(|| {
          map.map(|map| {
            let state = encoder.mapping_end(map.sources().len());
            CachedMap::new(map, state)
          })
        });
      }
    }
    generated_info
  }
}

impl<'source> Chunks<'source> for CachedSourceChunks<'source> {
  fn stream<'chunk>(
    &'chunk self,
    options: &MapOptions,
    on_chunk: OnChunk<'_, 'chunk>,
    on_source: OnSource<'_>,
    on_name: OnName<'_>,
  ) -> GeneratedInfo {
    let cache = &self.cache_source.cache;
    let cached = if options.columns {
      cache
        .column_map
        .get()
        .map(|value| value.as_ref().map(|cached| &cached.map))
    } else {
      cache
        .line_only_map
        .get()
        .map(|value| value.as_ref().map(|cached| &cached.map))
    };
    match cached {
      Some(Some(map)) => {
        let source = self.get_or_init_source();
        stream_chunks_of_source_map(options, source, map, on_chunk, on_source, on_name)
      }
      Some(None) => stream_chunks_of_raw_rope(self.cache_source.inner.as_ref(), options, on_chunk),
      None => self.stream_and_cache(options, on_chunk, on_source, on_name),
    }
  }
}

// Only ordered, in-range segments can bypass the replay filters. Check the
// actual text end separately, since transforms may report a different end.
#[derive(Default)]
struct MappingBounds {
  last_position: (u32, u32),
  invalid_position: bool,
  max_source_index: u32,
  max_name_index: Option<u32>,
}

impl MappingBounds {
  fn record(&mut self, mapping: &Mapping) {
    let position = (mapping.generated_line, mapping.generated_column);
    self.invalid_position |= mapping.generated_line == 0 || position < self.last_position;
    self.last_position = position;
    if let Some(original) = mapping.original {
      self.max_source_index = self.max_source_index.max(original.source_index);
      if let Some(index) = original.name_index {
        self.max_name_index = self.max_name_index.max(Some(index));
      }
    }
  }

  fn can_splice(&self, map: &SourceMap) -> bool {
    !self.invalid_position
      && (self.max_source_index as usize) < map.sources().len()
      && self
        .max_name_index
        .is_none_or(|index| (index as usize) < map.names().len())
  }
}

impl StreamChunks for CachedSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(CachedSourceChunks::new(self))
  }
}

impl Clone for CachedSource {
  fn clone(&self) -> Self {
    Self {
      inner: self.inner.clone(),
      cache: self.cache.clone(),
    }
  }
}

impl Hash for CachedSource {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    (self.cache.hash.get_or_init(|| {
      let mut hasher = FxHasher::default();
      self.inner.hash(&mut hasher);
      hasher.finish()
    }))
    .hash(state);
  }
}

impl PartialEq for CachedSource {
  fn eq(&self, other: &Self) -> bool {
    self.inner.as_ref() == other.inner.as_ref()
  }
}

impl Eq for CachedSource {}

impl std::fmt::Debug for CachedSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> Result<(), std::fmt::Error> {
    let indent = f.width().unwrap_or(0);
    let indent_str = format!("{:indent$}", "", indent = indent);

    writeln!(f, "{indent_str}CachedSource::new(")?;
    writeln!(
      f,
      "{indent_str}{:indent$?}",
      self.inner,
      indent = indent + 2
    )?;
    write!(f, "{indent_str}).boxed()")
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{
    ConcatSource, OriginalSource, RawBufferSource, RawStringSource, ReplaceSource, SourceExt,
    SourceMapSource, WithoutOriginalOptions,
  };

  #[test]
  fn line_number_should_not_add_one() {
    let source = ConcatSource::new([
      CachedSource::new(RawStringSource::from("\n")).boxed(),
      SourceMapSource::new(WithoutOriginalOptions {
        value: "\nconsole.log(1);\n".to_string(),
        name: "index.js".to_string(),
        source_map: SourceMap::new(
          ";AACA".into(),
          vec!["index.js".into()],
          vec![Some("// DELETE IT\nconsole.log(1)".into())],
          vec![],
        ),
      })
      .boxed(),
    ]);
    let map = source.map(&Default::default()).unwrap();
    assert_eq!(map.mappings(), ";;AACA");
  }

  #[test]
  fn should_allow_to_store_and_share_cached_data() {
    let original = OriginalSource::new("Hello World", "test.txt");
    let source = CachedSource::new(original);
    let clone = source.clone();

    // fill up cache
    let map_options = MapOptions::default();
    source.source();
    source.buffer();
    source.size();
    source.map(&map_options);

    let cached_map = clone
      .cache
      .column_map
      .get()
      .and_then(Option::as_ref)
      .unwrap();
    let map = source.map(&map_options).unwrap();
    assert_eq!(cached_map.map, map);
  }

  #[test]
  fn should_return_the_correct_size_for_binary_files() {
    let source = OriginalSource::new(String::from_utf8(vec![0; 256]).unwrap(), "file.wasm");
    let cached_source = CachedSource::new(source);

    assert_eq!(cached_source.size(), 256);
    assert_eq!(cached_source.size(), 256);
  }

  #[test]
  fn should_return_the_correct_size_for_cached_binary_files() {
    let source = OriginalSource::new(String::from_utf8(vec![0; 256]).unwrap(), "file.wasm");
    let cached_source = CachedSource::new(source);

    cached_source.source();
    assert_eq!(cached_source.size(), 256);
    assert_eq!(cached_source.size(), 256);
  }

  #[test]
  fn should_return_the_correct_size_for_text_files() {
    let source = OriginalSource::new("TestTestTest", "file.js");
    let cached_source = CachedSource::new(source);

    assert_eq!(cached_source.size(), 12);
    assert_eq!(cached_source.size(), 12);
  }

  #[test]
  fn should_return_the_correct_size_for_cached_text_files() {
    let source = OriginalSource::new("TestTestTest", "file.js");
    let cached_source = CachedSource::new(source);

    cached_source.source();
    assert_eq!(cached_source.size(), 12);
    assert_eq!(cached_source.size(), 12);
  }

  #[test]
  fn should_produce_correct_output_for_cached_raw_source() {
    let map_options = MapOptions::new(true);

    let source = RawStringSource::from("Test\nTest\nTest\n");
    let mut on_chunk_count = 0;
    let mut on_source_count = 0;
    let mut on_name_count = 0;
    let generated_info = {
      let chunks = source.stream_chunks();
      chunks.stream(
        &map_options,
        &mut |_chunk, _mapping| {
          on_chunk_count += 1;
        },
        &mut |_source_index, _source, _source_content| {
          on_source_count += 1;
        },
        &mut |_name_index, _name| {
          on_name_count += 1;
        },
      )
    };

    let cached_source = CachedSource::new(source);
    cached_source.stream_chunks().stream(
      &map_options,
      &mut |_chunk, _mapping| {},
      &mut |_source_index, _source, _source_content| {},
      &mut |_name_index, _name| {},
    );

    let mut cached_on_chunk_count = 0;
    let mut cached_on_source_count = 0;
    let mut cached_on_name_count = 0;
    let cached_generated_info = cached_source.stream_chunks().stream(
      &map_options,
      &mut |_chunk, _mapping| {
        cached_on_chunk_count += 1;
      },
      &mut |_source_index, _source, _source_content| {
        cached_on_source_count += 1;
      },
      &mut |_name_index, _name| {
        cached_on_name_count += 1;
      },
    );

    assert_eq!(on_chunk_count, cached_on_chunk_count);
    assert_eq!(on_source_count, cached_on_source_count);
    assert_eq!(on_name_count, cached_on_name_count);
    assert_eq!(generated_info, cached_generated_info);
  }

  #[test]
  fn should_have_correct_buffer_if_cache_buffer_from_cache_source() {
    let buf = vec![128u8];
    let source = CachedSource::new(RawBufferSource::from(buf.clone()));

    source.source();
    assert_eq!(source.buffer(), buf.as_slice());
  }

  #[test]
  fn hash_should_different_when_map_are_different() {
    let hash1 = {
      let mut source = ReplaceSource::new(OriginalSource::new("Hello", "hello.txt").boxed());
      source.insert_static(5, " world", None);
      let cache = CachedSource::new(source);
      let mut hasher = FxHasher::default();
      cache.hash(&mut hasher);
      hasher.finish()
    };

    let hash2 = {
      let source = OriginalSource::new("Hello world", "hello.txt").boxed();
      let cache = CachedSource::new(source);
      let mut hasher = FxHasher::default();
      cache.hash(&mut hasher);
      hasher.finish()
    };

    assert!(hash1 != hash2);
  }

  #[test]
  fn size_over_a_raw_buffer_source() {
    // buffer from PNG
    let raw = RawBufferSource::from(vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13]);
    let raw_size = raw.size();
    let cached = CachedSource::new(raw.boxed());
    let cached_size = cached.size();
    assert_eq!(raw_size, cached_size);
  }
}
