use memchr::memchr_iter;
use rspack_sources::{Mapping, SourceMap, encode_mappings};
use rustc_hash::FxHashMap;

use super::source_map_builder::SourceMapBuilder;

/// Borrow rows from the decoded input, leaving empty slices for lines without mappings.
fn index_mapping_lines(mappings: &mut [Mapping]) -> Vec<&[Mapping]> {
  let mut lines: Vec<&[Mapping]> = Vec::new();
  for row in mappings.chunk_by_mut(|a, b| a.generated_line == b.generated_line) {
    if !row.is_sorted_by_key(|m| m.generated_column) {
      // Preserve the input order at duplicate columns: the last segment wins.
      row.sort_by_key(|m| m.generated_column);
    }
    lines.resize(row[0].generated_line as usize - 1, &[]);
    lines.push(row);
  }
  lines
}

/// Reuse the previous segment or its successor for adjacent codegen positions.
fn find_segment<'a>(row: &'a [Mapping], column: u32, cursor: &mut usize) -> Option<&'a Mapping> {
  if let Some(current) = row.get(*cursor)
    && current.generated_column <= column
  {
    let Some(next) = row.get(*cursor + 1) else {
      return Some(current);
    };
    if next.generated_column > column {
      return Some(current);
    }
    if row
      .get(*cursor + 2)
      .is_none_or(|after| after.generated_column > column)
    {
      *cursor += 1;
      return Some(next);
    }
  }
  *cursor = row
    .partition_point(|m| m.generated_column <= column)
    .checked_sub(1)?;
  Some(&row[*cursor])
}

/// Index line starts once. ASCII columns are byte offsets; for other lines
/// record only the characters where UTF-8 and UTF-16 widths differ.
struct SourceTextIndex<'a> {
  text: &'a str,
  line_starts: Vec<usize>,
  ascii: bool,
  wide: FxHashMap<usize, Vec<(usize, usize)>>,
}

impl<'a> SourceTextIndex<'a> {
  fn new(text: &'a str) -> Self {
    let newlines = memchr_iter(b'\n', text.as_bytes());
    let mut line_starts = Vec::with_capacity(newlines.clone().count() + 1);
    line_starts.push(0);
    line_starts.extend(newlines.map(|newline| newline + 1));
    Self {
      text,
      line_starts,
      ascii: text.is_ascii(),
      wide: FxHashMap::default(),
    }
  }

  fn slice(&mut self, line: u32, column: u32, len: u32) -> Option<&'a str> {
    let row = line.checked_sub(1)? as usize;
    let start = *self.line_starts.get(row)?;
    let end = self
      .line_starts
      .get(row + 1)
      .copied()
      .unwrap_or(self.text.len());
    let text = &self.text[start..end];
    let start = column as usize;
    let end = column.checked_add(len)? as usize;
    if self.ascii {
      return text.get(start..end);
    }
    let wide = self.wide.entry(row).or_insert_with(|| {
      let mut changes = Vec::new();
      let mut extra = 0;
      for (byte, ch) in text.char_indices().filter(|(_, ch)| !ch.is_ascii()) {
        extra += ch.len_utf8() - ch.len_utf16();
        changes.push((byte + ch.len_utf8() - extra, extra));
      }
      changes
    });
    let byte = |col: usize| {
      let n = wide.partition_point(|&(end, _)| end <= col);
      col.saturating_add(n.checked_sub(1).map_or(0, |i| wide[i].1))
    };
    text.get(byte(start)..byte(end))
  }
}

fn generated_end_position(code: &str) -> (u32, u32) {
  let mut newlines = memchr_iter(b'\n', code.as_bytes());
  match newlines.next_back() {
    Some(last) => (
      newlines.count() as u32 + 2,
      rspack_sources::utf16_len(&code[last + 1..]) as u32,
    ),
    None => (1, rspack_sources::utf16_len(code) as u32),
  }
}

/// Trace codegen positions while the outer map is still numeric. Source and
/// name IDs are assigned in output order, so unused modules do not enter the map.
pub(super) fn build_combined_source_map<'a>(
  input: &'a SourceMap,
  intermediate: &str,
  generated: &str,
  outer: impl Iterator<Item = (u32, u32, u32, u32, Option<&'a str>)>,
) -> Option<SourceMap> {
  if input.mappings().is_empty() || generated.is_empty() {
    return None;
  }
  let mut intermediate_lines = None;
  let mut original_lines: Vec<Option<SourceTextIndex<'_>>> =
    (0..input.sources().len()).map(|_| None).collect();
  let mut segments = Vec::with_capacity(input.mappings().len() / 5);
  segments.extend(input.decoded_mappings());
  let lines = index_mapping_lines(&mut segments);
  let mut cursor = 0;
  let mut source_ids = vec![None; input.sources().len()];
  let mut name_ids = vec![None; input.names().len()];
  let mut builder = SourceMapBuilder::default();
  let end = generated_end_position(generated);
  // Codegen often visits progressively larger offsets within a coarse input segment.
  // Compare only the new suffix of a prefix that already matched.
  let mut previous_prefix = None;
  let mut trace = |line: u32, column, outer_name: Option<&'a str>| {
    let row = lines.get(line.checked_sub(1)? as usize)?;
    let segment = find_segment(row, column, &mut cursor)?;
    let mut location = segment.original?;
    if location.original_line == 0 {
      return None;
    }
    let id = location.source_index as usize;
    location.source_index = *source_ids.get_mut(id)?.get_or_insert_with(|| {
      builder.add_source(
        input.sources()[id].clone(),
        input.get_source_content(id).cloned(),
      )
    });
    let offset = column - segment.generated_column;
    let mut inner_name = location
      .name_index
      .filter(|&id| (id as usize) < name_ids.len());
    let mut verified_name = None;
    if (offset != 0 || (inner_name.is_none() && outer_name.is_some()))
      && let Some(content) = input.get_source_content(id)
    {
      let original = original_lines[id].get_or_insert_with(|| SourceTextIndex::new(content));
      if offset != 0 {
        let key = (line, segment.generated_column);
        let start = match previous_prefix {
          Some((previous, len)) if previous == key && len <= offset => len,
          _ => 0,
        };
        let len = offset - start;
        // A previous successful slice guarantees that original_column + start fits.
        if let Some(prefix) = original.slice(
          location.original_line,
          location.original_column + start,
          len,
        ) && intermediate_lines
          .get_or_insert_with(|| SourceTextIndex::new(intermediate))
          .slice(line, segment.generated_column + start, len)
          == Some(prefix)
        {
          previous_prefix = Some((key, offset));
          location.original_column += offset;
          inner_name = None;
        }
      }
      if inner_name.is_none() {
        verified_name = outer_name.filter(|text| {
          original.slice(
            location.original_line,
            location.original_column,
            rspack_sources::utf16_len(text) as u32,
          ) == Some(*text)
        });
      }
    }
    location.name_index = if let Some(id) = inner_name {
      let i = id as usize;
      Some(*name_ids[i].get_or_insert_with(|| builder.add_name(&input.names()[i])))
    } else {
      verified_name.map(|name| builder.add_name(name))
    };
    Some(location)
  };
  let mappings = encode_mappings(outer.take_while(|&(line, col, ..)| (line, col) < end).map(
    |(generated_line, generated_column, line, column, name)| Mapping {
      generated_line,
      generated_column,
      original: trace(line, column, name),
    },
  ));
  if mappings.is_empty() {
    return None;
  }
  for &ignored in input.ignore_list().unwrap_or_default() {
    if let Some(&Some(id)) = source_ids.get(ignored as usize) {
      builder.add_to_ignore_list(id);
    }
  }
  Some(builder.into_source_map(mappings))
}
