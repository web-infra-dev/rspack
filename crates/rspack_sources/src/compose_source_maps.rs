//! Direct composition of the numeric maps produced for large minimized chunks.
//! The stream path remains responsible for span-producing sources and other map shapes.
use std::ops::Range;

use bytes_str::BytesStr;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::{
  BoxSource, CachedSource, ConcatSource, MapOptions, Mapping, OriginalLocation, OriginalSource,
  ReplaceSource, Source, SourceMap, SourceMapMappings, SourceMapSource,
  encoder::FullMappingsEncoder,
  helpers::{GeneratedInfo, TextSpan, collect_map, get_generated_source_info},
  line_index::{IndexedLine, LineIndex},
  source::{CompactMapping, CompactMappingsBuilder, MappingToken},
};

const UNSEEN: u32 = u32::MAX;
const WIDE: usize = usize::MAX - 1;
const SOURCE_INDEX_BLOCK: usize = 1024;
const BATCH_TOKENS: usize = 64 * 1024;
const BLOCK_TOKENS: usize = 8 * 1024;

/// Get a full-column map for an upcoming composition.
/// When collecting new mappings, store them as compact tokens if their coordinates fit.
pub fn map_for_composition(source: &BoxSource) -> Option<SourceMap> {
  let source_type = source.as_ref().as_any();
  if let Some(cached) = source_type.downcast_ref::<CachedSource>() {
    if let Some(map) = cached.cached_columns_map() {
      return map.as_ref().map(SourceMap::as_borrowed);
    }
    // Keep the temporary tokens out of the long-lived map cache.
    return map_for_composition(cached.inner());
  }
  let replacement = source_type.downcast_ref::<ReplaceSource>();
  if let Some(replacement) = replacement
    && replacement.replacements().is_empty()
  {
    return map_for_composition(replacement.inner());
  }

  if source_type.is::<ConcatSource>()
    || source_type.is::<OriginalSource>()
    || replacement.is_some()
    || source_type
      .downcast_ref::<SourceMapSource>()
      .is_some_and(|source| source.inner_source_map().is_some())
  {
    if !source.mapped() {
      return None;
    }
    let chunks = source.stream_chunks();
    return collect_map(
      chunks.as_ref(),
      true,
      CompactMappingsBuilder::default(),
      CompactMappingsBuilder::push,
      CompactMappingsBuilder::finish,
    );
  }
  source.map(&MapOptions::default())
}

fn line_starts(bytes: &[u8], base: usize, end: usize) -> impl Iterator<Item = u32> + '_ {
  memchr::memchr_iter(b'\n', bytes)
    .map(move |newline| base + newline + 1)
    .take_while(move |&offset| offset < end)
    .map(|offset| offset as u32)
}

fn ascii_line_offsets(text: &[u8], capacity: usize) -> Option<Vec<u32>> {
  const TEXT_BLOCK: usize = 2 * 1024 * 1024;
  let mut offsets = Vec::with_capacity(capacity);
  offsets.push(0);
  if text.len() >= 2 * TEXT_BLOCK {
    let parts = text
      .par_chunks(TEXT_BLOCK)
      .enumerate()
      .map(|(index, bytes)| {
        bytes
          .is_ascii()
          .then(|| line_starts(bytes, index * TEXT_BLOCK, text.len()).collect::<Vec<_>>())
      })
      .collect::<Vec<_>>();
    for part in parts {
      offsets.extend(part?);
    }
  } else if text.is_ascii() {
    offsets.extend(line_starts(text, 0, text.len()));
  } else {
    return None;
  }
  offsets.push(text.len() as u32);
  Some(offsets)
}

struct InnerIndex<'a> {
  tokens: &'a [CompactMapping],
  rows: Vec<u32>,
  text: &'a str,
  text_rows: Vec<u32>,
}

#[derive(Default)]
struct RowCursor {
  line: u32,
  tokens: Range<usize>,
  // The next position after the previous hit. Zero means there was no hit.
  next: usize,
  text: Range<u32>,
}

impl<'a> InnerIndex<'a> {
  fn new(tokens: &'a [CompactMapping], text: &'a str, source_count: usize) -> Option<Self> {
    if text.is_empty() || text.len() > u32::MAX as usize || tokens.len() > u32::MAX as usize {
      return None;
    }
    let text_rows = ascii_line_offsets(text.as_bytes(), tokens.len())?;
    let mut rows = Vec::with_capacity(text_rows.len());
    let mut row = 0;
    let mut last = None;
    let mut width = text_rows[1] - text_rows[0];
    for (index, token) in tokens.iter().enumerate() {
      if token.source_index != u16::MAX && usize::from(token.source_index) >= source_count {
        return None;
      }
      if token.line_delta != 0 {
        if last.is_some_and(|col| u32::from(col) >= width) {
          return None;
        }
        row += usize::from(token.line_delta);
        width = text_rows.get(row + 1)? - text_rows[row];
        rows.resize(row + 1, index as u32);
        last = None;
      } else if index == 0 {
        rows.push(0);
      }
      if last.is_some_and(|col| col >= token.generated_column) {
        return None;
      }
      last = Some(token.generated_column);
    }
    if last.is_some_and(|col| u32::from(col) >= width) {
      return None;
    }
    Some(Self {
      tokens,
      rows,
      text,
      text_rows,
    })
  }

  #[inline]
  fn lookup(&self, cursor: &mut RowCursor, line: u32, column: u32) -> Option<usize> {
    let row = line.checked_sub(1)? as usize;
    if cursor.line != line {
      let start = *self.rows.get(row)? as usize;
      let end = self
        .rows
        .get(row + 1)
        .map_or(self.tokens.len(), |&end| end as usize);
      *cursor = RowCursor {
        line,
        tokens: start..end,
        ..Default::default()
      };
    }
    let row_tokens = &self.tokens[cursor.tokens.clone()];
    if row_tokens.len() <= 4 {
      let index = row_tokens
        .iter()
        .rposition(|token| u32::from(token.generated_column) <= column)?;
      return Some(cursor.tokens.start + index);
    }

    let mut next = 0;
    if cursor.next != 0 && u32::from(row_tokens[cursor.next - 1].generated_column) <= column {
      next = cursor.next;
    }
    let stop = (next + 8).min(row_tokens.len());
    while next < stop && u32::from(row_tokens[next].generated_column) <= column {
      next += 1;
    }
    if next == stop {
      next +=
        row_tokens[next..].partition_point(|token| u32::from(token.generated_column) <= column);
    }
    cursor.next = next;
    Some(cursor.tokens.start + next.checked_sub(1)?)
  }

  #[inline]
  fn matches(&self, cursor: &mut RowCursor, token: usize, original_text: &str) -> bool {
    if cursor.text.is_empty() {
      let row = cursor.line as usize - 1;
      cursor.text = self.text_rows[row]..self.text_rows[row + 1];
    }
    let line_start = cursor.text.start as usize;
    let start = line_start + usize::from(self.tokens[token].generated_column);
    let end = if token + 1 < cursor.tokens.end {
      line_start + usize::from(self.tokens[token + 1].generated_column)
    } else {
      cursor.text.end as usize
    };
    self.text.as_bytes()[start..end].starts_with(original_text.as_bytes())
  }
}

#[derive(Clone, Copy)]
enum OriginalLine<'text, 'index> {
  Ascii(&'text str),
  Wide(IndexedLine<'text, 'index>),
}

impl<'text> OriginalLine<'text, '_> {
  #[inline]
  fn slice(self, start: usize, end: usize) -> &'text str {
    match self {
      Self::Ascii(line) => &line[start.min(line.len())..end.min(line.len())],
      Self::Wide(line) => line.substring(start, end),
    }
  }
}

struct OriginalLines<'a> {
  ranges: Vec<(usize, usize)>,
  offsets: Vec<u32>,
  wide: FxHashMap<usize, LineIndex<'a>>,
}

impl<'a> OriginalLines<'a> {
  fn new(contents: &'a [Option<BytesStr>]) -> Self {
    let mut index = Self {
      ranges: vec![(0, 0); contents.len()],
      offsets: Vec::with_capacity(contents.len().saturating_mul(8)),
      wide: FxHashMap::default(),
    };
    for (id, text) in contents.iter().enumerate() {
      let Some(text) = text else { continue };
      if text.is_ascii() && u32::try_from(text.len()).is_ok() {
        let start = index.offsets.len();
        if !text.is_empty() {
          index.offsets.push(0);
          index
            .offsets
            .extend(line_starts(text.as_bytes(), 0, text.len()));
          index.offsets.push(text.len() as u32);
        }
        index.ranges[id] = (start, index.offsets.len());
      } else {
        index.wide.insert(id, LineIndex::new(text));
        index.ranges[id] = (WIDE, 0);
      }
    }
    index
  }

  #[inline]
  fn line(&self, id: usize, text: &'a str, line: u32) -> Option<OriginalLine<'a, '_>> {
    let row = line.checked_sub(1)? as usize;
    let (start, end) = self.ranges[id];
    if start == WIDE {
      self.wide.get(&id)?.get(row).map(OriginalLine::Wide)
    } else {
      let row = start + row;
      if row + 1 < end {
        Some(OriginalLine::Ascii(
          &text[self.offsets[row] as usize..self.offsets[row + 1] as usize],
        ))
      } else {
        None
      }
    }
  }
}

#[derive(Clone, Copy)]
struct Resolved {
  source: u16,
  line: u16,
  column: u32,
  name: u32,
}

impl Resolved {
  const EMPTY: Self = Self {
    source: u16::MAX,
    line: 0,
    column: 0,
    name: UNSEEN,
  };
}

struct Resolver<'text, 'index> {
  index: &'index InnerIndex<'text>,
  original_lines: &'index [OriginalLines<'text>],
  contents: &'text [Option<BytesStr>],
  outer_names: &'text [BytesStr],
  cursor: RowCursor,
  last_line: (usize, u32),
  // A source can have content even when the requested line is missing.
  line: Option<Option<OriginalLine<'text, 'index>>>,
}

impl<'text, 'index> Resolver<'text, 'index> {
  #[inline]
  fn original_line(
    &mut self,
    source_id: usize,
    line: u32,
  ) -> Option<Option<OriginalLine<'text, 'index>>> {
    let key = (source_id, line);
    if self.last_line != key {
      self.last_line = key;
      self.line = self
        .contents
        .get(source_id)
        .and_then(Option::as_ref)
        .map(|content| {
          self.original_lines[source_id / SOURCE_INDEX_BLOCK].line(
            source_id % SOURCE_INDEX_BLOCK,
            content,
            line,
          )
        });
    }
    self.line
  }

  #[inline]
  fn resolve(&mut self, token: &MappingToken) -> Option<Resolved> {
    if token.source_index != 0 {
      return None;
    }
    let idx = self
      .index
      .lookup(&mut self.cursor, token.original_line, token.original_column)?;
    let matched = &self.index.tokens[idx];
    let source_id = matched.source_index as usize;
    if matched.source_index == u16::MAX {
      return None;
    }
    let line = u32::from(matched.original_line);
    let mut col = u32::from(matched.original_column);
    let mut inner_name = matched.name_index;
    let delta = token.original_column - u32::from(matched.generated_column);
    let original_line = if delta != 0 || (inner_name == u16::MAX && token.name_index != UNSEEN) {
      self.original_line(source_id, line)
    } else {
      None
    };
    if delta != 0
      && let Some(Some(text)) = original_line
      && self.index.matches(
        &mut self.cursor,
        idx,
        text.slice(col as usize, (col as usize).saturating_add(delta as usize)),
      )
    {
      col = col.wrapping_add(delta);
      inner_name = u16::MAX;
    }
    let name = if inner_name != u16::MAX {
      u32::from(inner_name)
    } else if let Some(name) = self.outer_names.get(token.name_index as usize)
      && let Some(original_line) = original_line
      && original_line.map_or("", |line| {
        line.slice(col as usize, col as usize + name.len())
      }) == name.as_str()
    {
      OUTER_NAME | token.name_index
    } else {
      UNSEEN
    };
    Some(Resolved {
      source: matched.source_index,
      line: matched.original_line,
      column: col,
      name,
    })
  }
}

// Keep the input table and the id in one word until first-use renumbering.
const OUTER_NAME: u32 = 1 << 31;

pub(crate) fn compose(
  value: &str,
  input: &str,
  inner: &SourceMap,
  outer: &SourceMap,
) -> Option<SourceMap> {
  if !inner.source_root().is_none_or(str::is_empty)
    || !outer.source_root().is_none_or(str::is_empty)
  {
    return None;
  }
  let compact = inner.compact_mappings()?;
  let tokens = outer.numeric_mappings()?;
  // Other source maps keep the existing streaming implementation. The parallel
  // work and its buffers pay off on the large JavaScript chunks of the minimizer.
  if tokens.len() < 2 * BATCH_TOKENS || rayon::current_num_threads() == 1 {
    return None;
  }
  let eof = get_generated_source_info(TextSpan::new(value));
  let inner_sources = inner.sources();
  let contents = inner.sources_content();
  let outer_names = outer.names();
  if outer_names.len() >= OUTER_NAME as usize {
    return None;
  }
  let contents = &contents[..contents.len().min(inner_sources.len())];
  let (index, original_lines) = rayon::join(
    || InnerIndex::new(compact, input, inner_sources.len()),
    || {
      contents
        .par_chunks(SOURCE_INDEX_BLOCK)
        .map(OriginalLines::new)
        .collect::<Vec<_>>()
    },
  );
  let index = index?;

  let mut output = MapOutput::new(inner, outer_names, eof, tokens.len());
  let resolve_batch = |batch: &[MappingToken], resolved: &mut [Resolved]| {
    batch
      .par_chunks(BLOCK_TOKENS)
      .zip(resolved.par_chunks_mut(BLOCK_TOKENS))
      .for_each(|(tokens, resolved)| {
        let mut resolver = Resolver {
          index: &index,
          original_lines: &original_lines,
          contents,
          outer_names,
          cursor: RowCursor::default(),
          last_line: (usize::MAX, 0),
          line: None,
        };
        for (token, result) in tokens.iter().zip(resolved) {
          *result = resolver.resolve(token).unwrap_or(Resolved::EMPTY);
        }
      });
  };

  // Two buffers cap the live resolved mappings at about 1.5 MiB, while
  // ordered emission of one batch overlaps resolving the next.
  let mut resolved = vec![Resolved::EMPTY; BATCH_TOKENS];
  let mut next_resolved = vec![Resolved::EMPTY; BATCH_TOKENS];
  let (mut current, remaining) = tokens.split_at(BATCH_TOKENS);
  resolve_batch(current, &mut resolved);
  for next in remaining.chunks(BATCH_TOKENS) {
    rayon::join(
      || output.emit_batch(current, &resolved),
      || resolve_batch(next, &mut next_resolved[..next.len()]),
    );
    std::mem::swap(&mut resolved, &mut next_resolved);
    current = next;
  }
  output.emit_batch(current, &resolved);
  output.finish()
}

// Keep first-use source/name ordering and the VLQ state in one ordered stream.
struct MapOutput<'a> {
  inner: &'a SourceMap,
  outer_names: &'a [BytesStr],
  source_ids: Vec<u32>,
  name_ids: [Vec<u32>; 2],
  sources: IdTable<'a>,
  names: IdTable<'a>,
  contents: Vec<Option<BytesStr>>,
  eof: GeneratedInfo,
  active_line: u32,
  encoder: FullMappingsEncoder,
}

#[derive(Default)]
struct IdTable<'a> {
  ids: FxHashMap<&'a str, u32>,
  values: Vec<BytesStr>,
}

impl<'a> IdTable<'a> {
  #[inline]
  fn intern(&mut self, text: &'a BytesStr) -> u32 {
    *self.ids.entry(text.as_str()).or_insert_with(|| {
      let id = self.values.len() as u32;
      self.values.push(text.clone());
      id
    })
  }
}

impl<'a> MapOutput<'a> {
  fn new(
    inner: &'a SourceMap,
    outer_names: &'a [BytesStr],
    eof: GeneratedInfo,
    count: usize,
  ) -> Self {
    let sources = inner.sources().len();
    Self {
      inner,
      outer_names,
      source_ids: vec![UNSEEN; sources],
      name_ids: [
        vec![UNSEEN; inner.names().len()],
        vec![UNSEEN; outer_names.len()],
      ],
      sources: IdTable {
        ids: FxHashMap::with_capacity_and_hasher(sources, Default::default()),
        values: Vec::with_capacity(sources),
      },
      names: IdTable::default(),
      contents: Vec::with_capacity(sources),
      eof,
      active_line: 0,
      encoder: FullMappingsEncoder::with_capacity(count.saturating_mul(4).min(8 * 1024 * 1024)),
    }
  }

  #[inline]
  fn source_id(&mut self, source: u16) -> u32 {
    let id = usize::from(source);
    let mapped = &mut self.source_ids[id];
    if *mapped == UNSEEN {
      *mapped = self.sources.intern(&self.inner.sources()[id]);
      if *mapped as usize == self.contents.len() {
        self
          .contents
          .push(self.inner.get_source_content(id).cloned());
      }
    }
    *mapped
  }

  #[inline]
  fn name_id(&mut self, name: u32) -> Option<u32> {
    if name == UNSEEN {
      return None;
    }
    let id = (name & !OUTER_NAME) as usize;
    let (input, ids) = if name & OUTER_NAME == 0 {
      (self.inner.names(), &mut self.name_ids[0])
    } else {
      (self.outer_names, &mut self.name_ids[1])
    };
    let text = input.get(id)?;
    let mapped = &mut ids[id];
    if *mapped == UNSEEN {
      *mapped = self.names.intern(text);
    }
    Some(*mapped)
  }

  fn emit_batch(&mut self, tokens: &[MappingToken], resolved: &[Resolved]) {
    for (token, result) in tokens.iter().zip(resolved) {
      if token.generated_line > self.eof.generated_line
        || (token.generated_line == self.eof.generated_line
          && token.generated_column >= self.eof.generated_column)
      {
        continue;
      }
      if token.source_index != UNSEEN {
        self.active_line = token.generated_line;
      } else if self.active_line != token.generated_line {
        continue;
      }

      let original = (result.source != u16::MAX).then(|| OriginalLocation {
        source_index: self.source_id(result.source),
        original_line: u32::from(result.line),
        original_column: result.column,
        name_index: self.name_id(result.name),
      });
      self.encoder.encode(&Mapping {
        generated_line: token.generated_line,
        generated_column: token.generated_column,
        original,
      });
    }
  }

  fn finish(mut self) -> Option<SourceMap> {
    let mappings = self.encoder.drain();
    if mappings.is_empty() {
      return None;
    }
    if self.contents.iter().all(Option::is_none) {
      self.contents.clear();
    }
    Some(SourceMap::new_with_mappings(
      SourceMapMappings::from_encoder(mappings),
      self.sources.values,
      self.contents,
      self.names.values,
    ))
  }
}
