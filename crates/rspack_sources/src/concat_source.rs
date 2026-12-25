use std::{
  borrow::Cow,
  cell::{OnceCell, RefCell},
  hash::{Hash, Hasher},
  sync::{Mutex, OnceLock},
};

use bytes_str::BytesStr;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  BoxSource, CachedSource, MapOptions, RawStringSource, Source, SourceExt, SourceMap, SourceValue,
  encoder::{LinesOnlyMappingsEncoder, MappingsEncoder},
  helpers::{Chunks, GeneratedInfo, OnChunk, OnName, OnSource, StreamChunks, TextSpan, build_map},
  linear_map::LinearMap,
  raw_source::RawStringChunks,
  source_map::Mapping,
};

/// Concatenate multiple [Source]s to a single [Source].
///
/// - [webpack-sources docs](https://github.com/webpack/webpack-sources/#concatsource).
///
/// ```
/// use rspack_sources::{
///   BoxSource, ConcatSource, MapOptions, OriginalSource, RawStringSource, Source, SourceExt,
///   SourceMap,
/// };
///
/// let mut source = ConcatSource::new([
///   RawStringSource::from("Hello World\n".to_string()).boxed(),
///   OriginalSource::new(
///     "console.log('test');\nconsole.log('test2');\n",
///     "console.js",
///   )
///   .boxed(),
/// ]);
/// source.add(OriginalSource::new("Hello2\n", "hello.md"));
///
/// assert_eq!(source.size(), 62);
/// assert_eq!(
///   source.source().into_string_lossy(),
///   "Hello World\nconsole.log('test');\nconsole.log('test2');\nHello2\n"
/// );
/// assert_eq!(
///   source.map(&MapOptions::new(false)).unwrap(),
///   SourceMap::from_json(
///     r#"{
///       "version": 3,
///       "mappings": ";AAAA;AACA;ACDA",
///       "names": [],
///       "sources": ["console.js", "hello.md"],
///       "sourcesContent": [
///         "console.log('test');\nconsole.log('test2');\n",
///         "Hello2\n"
///       ]
///     }"#
///       .to_string(),
///   )
///   .unwrap()
/// );
/// ```
#[derive(Default)]
pub struct ConcatSource {
  children: Mutex<Vec<BoxSource>>,
  is_optimized: OnceLock<Vec<BoxSource>>,
}

impl Clone for ConcatSource {
  fn clone(&self) -> Self {
    Self {
      children: Mutex::new(self.children.lock().unwrap().clone()),
      is_optimized: match self.is_optimized.get() {
        Some(children) => {
          let once_lock = OnceLock::new();
          once_lock.get_or_init(|| children.clone());
          once_lock
        }
        None => OnceLock::default(),
      },
    }
  }
}

impl std::fmt::Debug for ConcatSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let indent = f.width().unwrap_or(0);
    let indent_str = format!("{:indent$}", "", indent = indent);

    writeln!(f, "{indent_str}ConcatSource::new(vec![")?;

    let original_children = self.children.lock().unwrap();
    let children = match self.is_optimized.get() {
      Some(optimized_children) => optimized_children,
      None => original_children.as_ref(),
    };
    for child in children {
      writeln!(f, "{:indent$?},", child, indent = indent + 2)?;
    }
    write!(f, "{indent_str}]).boxed()")
  }
}

impl ConcatSource {
  /// Create a [ConcatSource] with [Source]s.
  pub fn new<S, T>(sources: S) -> Self
  where
    T: Source + 'static,
    S: IntoIterator<Item = T>,
  {
    let mut concat_source = ConcatSource::default();
    for source in sources {
      concat_source.add(source);
    }
    concat_source
  }

  fn optimized_children(&self) -> &[BoxSource] {
    self.is_optimized.get_or_init(|| {
      let mut children = self.children.lock().unwrap();
      optimize(&mut children)
    })
  }

  /// Get the (optimized) children of this concat source.
  pub fn children(&self) -> &[BoxSource] {
    self.optimized_children()
  }

  /// Add a [Source] to concat.
  pub fn add<S: Source + 'static>(&mut self, source: S) {
    // `&mut self` guarantees exclusive access, so the Mutex doesn't need to be
    // locked here — `get_mut` skips the atomic acquire/release. This matters
    // because `add` is called many hundreds of times per chunk in rspack's
    // code-generation hot path.
    let children = self
      .children
      .get_mut()
      .expect("ConcatSource children mutex poisoned");

    if let Some(optimized_children) = self.is_optimized.take() {
      *children = optimized_children;
    }

    // First check if it's already a BoxSource containing a ConcatSource
    if let Some(box_source) = source.as_any().downcast_ref::<BoxSource>() {
      if let Some(concat_source) = box_source.as_ref().as_any().downcast_ref::<ConcatSource>() {
        // Extend with existing children (cheap clone due to Arc)
        let original_children = concat_source.children.lock().unwrap();
        let other_children = match concat_source.is_optimized.get() {
          Some(optimized_children) => optimized_children,
          None => original_children.as_ref(),
        };
        children.extend(other_children.iter().cloned());
        return;
      }
    }

    // Check if the source itself is a ConcatSource
    if let Some(concat_source) = source.as_any().downcast_ref::<ConcatSource>() {
      // Extend with existing children (cheap clone due to Arc)
      let original_children = concat_source.children.lock().unwrap();
      let other_children = match concat_source.is_optimized.get() {
        Some(optimized_children) => optimized_children,
        None => original_children.as_ref(),
      };
      children.extend(other_children.iter().cloned());
    } else {
      // Regular source - box it and add to children
      children.push(source.boxed());
    }
  }
}

impl Source for ConcatSource {
  fn source(&self) -> SourceValue<'_> {
    let children = self.optimized_children();
    if children.len() == 1 {
      return children[0].source();
    }

    let mut string = String::with_capacity(self.size());
    let mut on_chunk = |chunk| {
      string.push_str(chunk);
    };
    children.iter().for_each(|child| {
      child.rope(&mut on_chunk);
    });
    SourceValue::String(Cow::Owned(string))
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    let children = self.optimized_children();
    children.iter().for_each(|child| {
      child.rope(on_chunk);
    });
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    let children = self.optimized_children();
    if children.len() == 1 {
      children[0].buffer()
    } else {
      // Use to_writer to avoid multiple heap allocations that would occur
      // when concatenating nested ConcatSource instances directly
      let mut buffer = Vec::with_capacity(self.size());
      self.to_writer(&mut buffer).unwrap();
      Cow::Owned(buffer)
    }
  }

  fn size(&self) -> usize {
    self
      .optimized_children()
      .iter()
      .map(|child| child.size())
      .sum()
  }

  fn map(&self, options: &MapOptions) -> Option<SourceMap> {
    if !options.columns {
      let children = self.optimized_children();
      if children.len() > 1 {
        return concat_line_maps(children);
      }
    }
    let chunks = ConcatSourceChunks::new(self);
    build_map(options, |options, encoder, on_source, on_name| {
      chunks.stream_into(options, ConcatOutput::Map(encoder), on_source, on_name)
    })
  }

  fn to_writer(&self, writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    for child in self.optimized_children() {
      child.to_writer(writer)?;
    }
    Ok(())
  }
}

impl Hash for ConcatSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    "ConcatSource".hash(state);
    for child in self.optimized_children().iter() {
      child.hash(state);
    }
  }
}

impl PartialEq for ConcatSource {
  fn eq(&self, other: &Self) -> bool {
    self.optimized_children() == other.optimized_children()
  }
}
impl Eq for ConcatSource {}

fn reserve_source_indices(
  source_indices: &mut HashMap<BytesStr, u32>,
  child_index: usize,
  child_count: usize,
) {
  const SAMPLE_SIZE: usize = 64;
  const MAX_PREALLOCATED_SOURCES: usize = 8192;

  // Sample distinct paths once to avoid overallocating for wrappers and repeated sources.
  if child_index == SAMPLE_SIZE && source_indices.len() >= SAMPLE_SIZE / 4 {
    let distinct = source_indices.len().min(SAMPLE_SIZE);
    let estimated = (child_count / SAMPLE_SIZE * distinct).min(MAX_PREALLOCATED_SOURCES);
    source_indices.reserve(estimated.saturating_sub(source_indices.len()));
  }
}

/// Final line-only output needs neither text spans nor column and name offsets.
fn concat_line_maps(children: &[BoxSource]) -> Option<SourceMap> {
  let options = MapOptions {
    columns: false,
    final_source: true,
  };
  let mut encoder = LinesOnlyMappingsEncoder::new();
  let mut line_offset = 0;
  let mut sources = Vec::new();
  let mut sources_content = Vec::new();
  let mut source_indices = HashMap::default();
  let local_to_global = RefCell::new(LinearMap::new());
  for (i, child) in children.iter().enumerate() {
    reserve_source_indices(&mut source_indices, i, children.len());
    let source = child.as_ref().as_any();
    if let Some(raw) = source.downcast_ref::<RawStringSource>() {
      line_offset += memchr::memchr_iter(b'\n', &raw.buffer()).count() as u32;
      continue;
    }

    local_to_global.borrow_mut().clear();
    let mut add_source = |local, path: &BytesStr, content: Option<&BytesStr>| {
      let index = *source_indices.entry(path.clone()).or_insert_with(|| {
        let index = sources.len();
        sources.push(path.clone());
        if let Some(content) = content {
          sources_content.resize(index, None);
          sources_content.push(Some(content.clone()));
        }
        index as u32
      });
      local_to_global.borrow_mut().insert(local, index);
    };

    if let Some(cached) = source.downcast_ref::<CachedSource>()
      && let Some((map, end, newlines)) = cached.cached_line_map()
    {
      for (i, path) in map.sources().iter().enumerate() {
        add_source(i as u32, path, map.get_source_content(i));
      }
      encoder.append_cached_lines(map, end, line_offset, local_to_global.borrow().as_slice());
      line_offset += newlines;
      continue;
    }

    let end = child.stream_chunks().stream(
      &options,
      &mut |_, mut mapping| {
        let Some(original) = &mut mapping.original else {
          return;
        };
        let Some(&index) = local_to_global.borrow().get(&original.source_index) else {
          return;
        };
        original.source_index = index;
        mapping.generated_line += line_offset;
        encoder.encode(&mapping);
      },
      &mut add_source,
      &mut |_, _| {},
    );
    line_offset += end.generated_line - 1;
  }
  if !sources_content.is_empty() {
    sources_content.resize(sources.len(), None);
  }
  let mut mappings = encoder.drain();
  mappings.shrink_to_fit();
  (!mappings.is_empty()).then(|| SourceMap::new(mappings.into(), sources, sources_content, vec![]))
}

// Only clone a source or name when inserting it into the chunk table.
fn intern_index(
  table: &mut HashMap<BytesStr, u32>,
  key: &BytesStr,
  on_insert: impl FnOnce(u32),
) -> u32 {
  if let Some(&index) = table.get(key) {
    return index;
  }
  let index = table.len() as u32;
  table.insert(key.clone(), index);
  on_insert(index);
  index
}

enum ConcatOutput<'a, 'chunk> {
  Stream(OnChunk<'a, 'chunk>),
  Map(&'a mut MappingsEncoder),
}

impl<'chunk> ConcatOutput<'_, 'chunk> {
  #[inline(always)]
  fn emit(&mut self, chunk: Option<TextSpan<'chunk>>, mapping: Mapping) {
    match self {
      Self::Stream(on_chunk) => on_chunk(chunk, mapping),
      Self::Map(encoder) => encoder.encode(&mapping),
    }
  }
}

// A final map can consume a cached child without constructing its Chunks
// handle. Keep handles alive for transforms that borrow the emitted text.
enum ChildChunks<'source> {
  Raw(RawStringChunks<'source>),
  Cached(
    &'source CachedSource,
    OnceCell<Box<dyn Chunks<'source> + 'source>>,
  ),
  Other(Box<dyn Chunks<'source> + 'source>),
}

impl<'source> ChildChunks<'source> {
  fn new(source: &'source BoxSource) -> Self {
    let child = source.as_ref().as_any();
    if let Some(raw) = child.downcast_ref::<RawStringSource>() {
      Self::Raw(RawStringChunks::new(raw))
    } else if let Some(cached) = child.downcast_ref::<CachedSource>() {
      Self::Cached(cached, OnceCell::new())
    } else {
      Self::Other(source.stream_chunks())
    }
  }

  fn chunks(&self) -> &dyn Chunks<'source> {
    match self {
      Self::Raw(raw) => raw,
      Self::Cached(source, chunks) => chunks.get_or_init(|| source.stream_chunks()).as_ref(),
      Self::Other(chunks) => chunks.as_ref(),
    }
  }
}

struct ConcatSourceChunks<'source> {
  children: Vec<ChildChunks<'source>>,
}

impl<'source> ConcatSourceChunks<'source> {
  fn new(concat_source: &'source ConcatSource) -> Self {
    Self {
      children: concat_source
        .optimized_children()
        .iter()
        .map(ChildChunks::new)
        .collect(),
    }
  }
}

impl<'source> Chunks<'source> for ConcatSourceChunks<'source> {
  fn stream<'chunk>(
    &'chunk self,
    options: &MapOptions,
    on_chunk: OnChunk<'_, 'chunk>,
    on_source: OnSource<'_>,
    on_name: OnName<'_>,
  ) -> GeneratedInfo {
    self.stream_into(options, ConcatOutput::Stream(on_chunk), on_source, on_name)
  }
}

impl<'source> ConcatSourceChunks<'source> {
  fn stream_into<'chunk>(
    &'chunk self,
    options: &MapOptions,
    mut output: ConcatOutput<'_, 'chunk>,
    on_source: OnSource<'_>,
    on_name: OnName<'_>,
  ) -> GeneratedInfo {
    if let [child] = self.children.as_slice() {
      return child.chunks().stream(
        options,
        &mut |chunk, mapping| output.emit(chunk, mapping),
        on_source,
        on_name,
      );
    }
    let mut current_line_offset = 0;
    let mut current_column_offset = 0;
    let mut sources: HashMap<BytesStr, u32> = HashMap::default();
    let mut names: HashMap<BytesStr, u32> = HashMap::default();
    let mut need_to_close_mapping = false;
    let mut previous_names: &[BytesStr] = &[];
    let mut cached_name_indices = Vec::new();

    let source_indices: RefCell<LinearMap<u32>> = RefCell::new(LinearMap::default());
    let name_indices: RefCell<LinearMap<u32>> = RefCell::new(LinearMap::default());

    for (i, child) in self.children.iter().enumerate() {
      reserve_source_indices(&mut sources, i, self.children.len());
      source_indices.borrow_mut().clear();
      name_indices.borrow_mut().clear();
      let mut add_source = |i, source: &BytesStr, source_content: Option<&BytesStr>| {
        let index = intern_index(&mut sources, source, |index| {
          on_source(index, source, source_content)
        });
        source_indices.borrow_mut().insert(i, index);
      };
      let mut intern_name =
        |name: &BytesStr| intern_index(&mut names, name, |index| on_name(index, name));

      // A transform or a same-line join needs the ordinary event stream.
      // Only the terminal encoder can consume a whole child at once.
      if current_column_offset == 0
        && !need_to_close_mapping
        && let ConcatOutput::Map(MappingsEncoder::Full(encoder)) = &mut output
        && encoder.starts_new_line(current_line_offset)
        && let ChildChunks::Cached(cached, _) = child
        && let Some((map, encoder_state, text_end)) = cached.cached_column_map(options)
      {
        for (i, source) in map.sources().iter().enumerate() {
          add_source(i as u32, source, map.get_source_content(i));
        }
        // Repeated modules often have the same name table. Global indices are
        // append-only, so the previous translation remains valid across wrappers.
        if map.names() != previous_names {
          previous_names = map.names();
          cached_name_indices.clear();
          cached_name_indices.extend(previous_names.iter().map(intern_name));
        }
        encoder.append_cached_columns(
          map.mappings(),
          encoder_state,
          current_line_offset,
          source_indices.borrow().as_slice(),
          &cached_name_indices,
        );
        current_line_offset += text_end.generated_line - 1;
        current_column_offset = text_end.generated_column;
        need_to_close_mapping =
          encoder_state.active_mapping && encoder_state.generated_line == text_end.generated_line;
        continue;
      }
      let mut last_mapping_line = 0;
      let GeneratedInfo {
        generated_line,
        generated_column,
      } = child.chunks().stream(
        options,
        &mut |chunk, mapping| {
          let line = mapping.generated_line + current_line_offset;
          let column = if mapping.generated_line == 1 {
            mapping.generated_column + current_column_offset
          } else {
            mapping.generated_column
          };
          if need_to_close_mapping {
            if mapping.generated_line != 1 || mapping.generated_column != 0 {
              output.emit(
                None,
                Mapping {
                  generated_line: current_line_offset + 1,
                  generated_column: current_column_offset,
                  original: None,
                },
              );
            }
            need_to_close_mapping = false;
          }
          let original = mapping.original.and_then(|mut original| {
            original.source_index = *source_indices.borrow().get(&original.source_index)?;
            original.name_index = original
              .name_index
              .and_then(|index| name_indices.borrow().get(&index).copied());
            Some(original)
          });
          last_mapping_line = if original.is_some() {
            mapping.generated_line
          } else {
            0
          };
          output.emit(
            if options.final_source { None } else { chunk },
            Mapping {
              generated_line: line,
              generated_column: column,
              original,
            },
          );
        },
        &mut add_source,
        &mut |i, name| {
          name_indices.borrow_mut().insert(i, intern_name(name));
        },
      );
      if need_to_close_mapping && (generated_line != 1 || generated_column != 0) {
        output.emit(
          None,
          Mapping {
            generated_line: current_line_offset + 1,
            generated_column: current_column_offset,
            original: None,
          },
        );
        need_to_close_mapping = false;
      }
      if generated_line > 1 {
        current_column_offset = generated_column;
      } else {
        current_column_offset += generated_column;
      }
      need_to_close_mapping =
        need_to_close_mapping || (options.final_source && last_mapping_line == generated_line);
      current_line_offset += generated_line - 1;
    }
    GeneratedInfo {
      generated_line: current_line_offset + 1,
      generated_column: current_column_offset,
    }
  }
}

impl StreamChunks for ConcatSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(ConcatSourceChunks::new(self))
  }
}

fn optimize(children: &mut Vec<BoxSource>) -> Vec<BoxSource> {
  let original_children = std::mem::take(children);

  if original_children.len() <= 1 {
    return original_children; // Nothing to optimize
  }

  let mut new_children = Vec::with_capacity(original_children.len());
  let mut current_raw_sources = Vec::with_capacity(original_children.len());

  for child in original_children {
    if child.as_ref().as_any().is::<RawStringSource>() {
      current_raw_sources.push(child);
    } else {
      // Flush any pending raw sources before adding the non-raw source
      merge_raw_sources(&mut current_raw_sources, &mut new_children);
      new_children.push(child);
    }
  }

  // Flush any remaining pending raw sources
  merge_raw_sources(&mut current_raw_sources, &mut new_children);

  new_children
}

/// Helper function to merge and flush pending raw sources.
fn merge_raw_sources(raw_sources: &mut Vec<BoxSource>, new_children: &mut Vec<BoxSource>) {
  match raw_sources.len() {
    0 => {} // Nothing to flush
    1 => {
      // Single source - move it directly
      new_children.push(raw_sources.pop().unwrap());
    }
    _ => {
      // Multiple sources - merge them
      let capacity = raw_sources.iter().map(|s| s.size()).sum();
      let mut merged_content = String::with_capacity(capacity);
      for source in raw_sources.drain(..) {
        merged_content.push_str(source.source().into_string_lossy().as_ref());
      }
      let merged_source = RawStringSource::from(merged_content);
      new_children.push(merged_source.boxed());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{OriginalSource, RawBufferSource, RawStringSource};

  #[test]
  fn should_concat_two_sources() {
    let mut source = ConcatSource::new([
      RawStringSource::from("Hello World\n".to_string()).boxed(),
      OriginalSource::new(
        "console.log('test');\nconsole.log('test2');\n",
        "console.js",
      )
      .boxed(),
    ]);
    source.add(OriginalSource::new("Hello2\n", "hello.md"));

    let expected_source = "Hello World\nconsole.log('test');\nconsole.log('test2');\nHello2\n";
    assert_eq!(source.size(), 62);
    assert_eq!(source.source().into_string_lossy(), expected_source);
    assert_eq!(
      source.map(&MapOptions::new(false)).unwrap(),
      SourceMap::from_json(
        r#"{
          "version": 3,
          "mappings": ";AAAA;AACA;ACDA",
          "names": [],
          "sources": ["console.js", "hello.md"],
          "sourcesContent": [
            "console.log('test');\nconsole.log('test2');\n",
            "Hello2\n"
          ]
        }"#
          .to_string(),
      )
      .unwrap()
    );
    assert_eq!(
      source.map(&MapOptions::default()).unwrap(),
      SourceMap::from_json(
        r#"{
          "version": 3,
          "mappings": ";AAAA;AACA;ACDA",
          "names": [],
          "sources": ["console.js", "hello.md"],
          "sourcesContent": [
            "console.log('test');\nconsole.log('test2');\n",
            "Hello2\n"
          ]
        }"#
          .to_string()
      )
      .unwrap()
    );
  }

  #[test]
  fn should_concat_two_sources2() {
    let mut source = ConcatSource::new([
      RawStringSource::from("Hello World\n".to_string()).boxed(),
      OriginalSource::new(
        "console.log('test');\nconsole.log('test2');\n",
        "console.js",
      )
      .boxed(),
    ]);
    source.add(OriginalSource::new("Hello2\n", "hello.md"));

    let expected_source = "Hello World\nconsole.log('test');\nconsole.log('test2');\nHello2\n";
    assert_eq!(source.size(), 62);
    assert_eq!(source.source().into_string_lossy(), expected_source);
    assert_eq!(
      source.map(&MapOptions::new(false)).unwrap(),
      SourceMap::from_json(
        r#"{
          "version": 3,
          "mappings": ";AAAA;AACA;ACDA",
          "names": [],
          "sources": ["console.js", "hello.md"],
          "sourcesContent": [
            "console.log('test');\nconsole.log('test2');\n",
            "Hello2\n"
          ]
        }"#
          .to_string(),
      )
      .unwrap()
    );
    assert_eq!(
      source.map(&MapOptions::default()).unwrap(),
      SourceMap::from_json(
        r#"{
          "version": 3,
          "mappings": ";AAAA;AACA;ACDA",
          "names": [],
          "sources": ["console.js", "hello.md"],
          "sourcesContent": [
            "console.log('test');\nconsole.log('test2');\n",
            "Hello2\n"
          ]
        }"#
          .to_string()
      )
      .unwrap()
    );
  }

  #[test]
  fn should_concat_two_sources3() {
    let mut source = ConcatSource::new([
      RawBufferSource::from("Hello World\n".as_bytes()).boxed(),
      OriginalSource::new(
        "console.log('test');\nconsole.log('test2');\n",
        "console.js",
      )
      .boxed(),
    ]);
    source.add(OriginalSource::new("Hello2\n", "hello.md"));

    let expected_source = "Hello World\nconsole.log('test');\nconsole.log('test2');\nHello2\n";
    assert_eq!(source.size(), 62);
    assert_eq!(source.source().into_string_lossy(), expected_source);
    assert_eq!(
      source.map(&MapOptions::new(false)).unwrap(),
      SourceMap::from_json(
        r#"{
          "version": 3,
          "mappings": ";AAAA;AACA;ACDA",
          "names": [],
          "sources": ["console.js", "hello.md"],
          "sourcesContent": [
            "console.log('test');\nconsole.log('test2');\n",
            "Hello2\n"
          ]
        }"#
          .to_string(),
      )
      .unwrap()
    );
    assert_eq!(
      source.map(&MapOptions::default()).unwrap(),
      SourceMap::from_json(
        r#"{
          "version": 3,
          "mappings": ";AAAA;AACA;ACDA",
          "names": [],
          "sources": ["console.js", "hello.md"],
          "sourcesContent": [
            "console.log('test');\nconsole.log('test2');\n",
            "Hello2\n"
          ]
        }"#
          .to_string()
      )
      .unwrap()
    );
  }

  #[test]
  fn should_be_able_to_handle_strings_for_all_methods() {
    let mut source = ConcatSource::new([
      RawStringSource::from("Hello World\n".to_string()).boxed(),
      OriginalSource::new(
        "console.log('test');\nconsole.log('test2');\n",
        "console.js",
      )
      .boxed(),
    ]);
    let inner_source =
      ConcatSource::new([RawStringSource::from("("), "'string'".into(), ")".into()]);
    source.add(RawStringSource::from("console"));
    source.add(RawStringSource::from("."));
    source.add(RawStringSource::from("log"));
    source.add(inner_source);
    let expected_source =
      "Hello World\nconsole.log('test');\nconsole.log('test2');\nconsole.log('string')";
    let expected_map1 = SourceMap::from_json(
      r#"{
        "version": 3,
        "mappings": ";AAAA;AACA",
        "names": [],
        "sources": ["console.js"],
        "sourcesContent": ["console.log('test');\nconsole.log('test2');\n"]
      }"#
        .to_string(),
    )
    .unwrap();
    assert_eq!(source.size(), 76);
    assert_eq!(source.source().into_string_lossy(), expected_source);
    assert_eq!(source.buffer(), expected_source.as_bytes());

    let map = source.map(&MapOptions::new(false)).unwrap();
    assert_eq!(map, expected_map1);

    // TODO: test hash
  }

  #[test]
  fn should_return_null_as_map_when_only_generated_code_is_concatenated() {
    let source = ConcatSource::new([
      RawStringSource::from("Hello World\n"),
      RawStringSource::from("Hello World\n".to_string()),
      RawStringSource::from(""),
    ]);

    let result_text = source.source();
    let result_map = source.map(&MapOptions::default());
    let result_list_map = source.map(&MapOptions::new(false));

    assert_eq!(
      result_text.into_string_lossy(),
      "Hello World\nHello World\n"
    );
    assert!(result_map.is_none());
    assert!(result_list_map.is_none());
  }

  #[test]
  fn should_allow_to_concatenate_in_a_single_line() {
    let source = ConcatSource::new([
      OriginalSource::new("Hello", "hello.txt").boxed(),
      RawStringSource::from(" ").boxed(),
      OriginalSource::new("World ", "world.txt").boxed(),
      RawStringSource::from("is here\n").boxed(),
      OriginalSource::new("Hello\n", "hello.txt").boxed(),
      RawStringSource::from(" \n").boxed(),
      OriginalSource::new("World\n", "world.txt").boxed(),
      RawStringSource::from("is here").boxed(),
    ]);

    assert_eq!(
      source.map(&MapOptions::default()).unwrap(),
      SourceMap::from_json(
        r#"{
          "mappings": "AAAA,K,CCAA,M;ADAA;;ACAA",
          "names": [],
          "sources": ["hello.txt", "world.txt"],
          "sourcesContent": ["Hello", "World "],
          "version": 3
        }"#
          .to_string()
      )
      .unwrap(),
    );
    assert_eq!(
      source.source().into_string_lossy(),
      "Hello World is here\nHello\n \nWorld\nis here",
    );
  }

  #[test]
  fn should_allow_to_concat_buffer_sources() {
    let source = ConcatSource::new([
      RawStringSource::from("a"),
      RawStringSource::from("b"),
      RawStringSource::from("c"),
    ]);
    assert_eq!(source.source().into_string_lossy(), "abc");
    assert!(source.map(&MapOptions::default()).is_none());
  }

  #[test]
  fn should_flatten_nested_concat_sources() {
    let inner_concat = ConcatSource::new([
      RawStringSource::from("Hello "),
      RawStringSource::from("World"),
    ]);

    let outer_concat = ConcatSource::new([
      inner_concat.boxed(),
      RawStringSource::from("!").boxed(),
      ConcatSource::new([RawStringSource::from(" How"), RawStringSource::from(" are")]).boxed(),
      RawStringSource::from(" you?").boxed(),
    ]);

    assert_eq!(
      outer_concat.source().into_string_lossy(),
      "Hello World! How are you?"
    );
    // The key test: verify that nested ConcatSources are flattened
    // Should have 6 direct children instead of nested structure
    assert_eq!(outer_concat.optimized_children().len(), 1);
  }

  #[test]
  fn test_self_equality_no_deadlock() {
    let concat_source = ConcatSource::new([
      RawStringSource::from("Hello "),
      RawStringSource::from("World"),
    ])
    .boxed();
    assert_eq!(concat_source.as_ref(), concat_source.as_ref());

    concat_source.source();

    assert_eq!(concat_source.as_ref(), concat_source.as_ref());
  }

  #[test]
  fn test_debug_output() {
    let inner_concat = ConcatSource::new([
      RawStringSource::from("Hello "),
      RawStringSource::from("World"),
    ]);

    let mut outer_concat = ConcatSource::new([
      inner_concat.boxed(),
      RawStringSource::from("!").boxed(),
      ConcatSource::new([RawStringSource::from(" How"), RawStringSource::from(" are")]).boxed(),
      RawStringSource::from(" you?\n").boxed(),
    ]);

    assert_eq!(
      format!("{:?}", outer_concat),
      r#"ConcatSource::new(vec![
  RawStringSource::from_static("Hello ").boxed(),
  RawStringSource::from_static("World").boxed(),
  RawStringSource::from_static("!").boxed(),
  RawStringSource::from_static(" How").boxed(),
  RawStringSource::from_static(" are").boxed(),
  RawStringSource::from_static(" you?\n").boxed(),
]).boxed()"#
    );

    outer_concat.source();

    assert_eq!(
      format!("{:?}", outer_concat),
      r#"ConcatSource::new(vec![
  RawStringSource::from_static("Hello World! How are you?\n").boxed(),
]).boxed()"#
    );

    outer_concat.add(RawStringSource::from("I'm fine."));

    assert_eq!(
      format!("{:?}", outer_concat),
      r#"ConcatSource::new(vec![
  RawStringSource::from_static("Hello World! How are you?\n").boxed(),
  RawStringSource::from_static("I'm fine.").boxed(),
]).boxed()"#
    );

    outer_concat.source();

    assert_eq!(
      format!("{:?}", outer_concat),
      r#"ConcatSource::new(vec![
  RawStringSource::from_static("Hello World! How are you?\nI'm fine.").boxed(),
]).boxed()"#
    );
  }
}
