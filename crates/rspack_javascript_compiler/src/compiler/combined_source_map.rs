use bytes_str::BytesStr;
use rspack_sources::{Mapping, SourceMap, encode_mappings};
use rustc_hash::FxHashMap;

/// Rows share one allocation. A cursor handles repeated queries into the same
/// segment and advances to its immediate successor before trying binary search.
struct InputMappings {
  segments: Vec<Mapping>,
  starts: Vec<usize>,
  cursor: usize,
}

impl InputMappings {
  fn new(input: &SourceMap) -> Self {
    let mut segments = Vec::with_capacity(input.mappings().len() / 5);
    let mut starts = Vec::new();
    let mut unsorted = false;
    for mapping in input.decoded_mappings() {
      let line = mapping.generated_line as usize;
      if starts.len() < line {
        if unsorted {
          let start = *starts.last().expect("unsorted row has a start");
          segments[start..].sort_by_key(|m: &Mapping| m.generated_column);
          unsorted = false;
        }
        starts.resize(line, segments.len());
      } else if segments
        .last()
        .is_some_and(|m| m.generated_column > mapping.generated_column)
      {
        unsorted = true;
      }
      segments.push(mapping);
    }
    if unsorted {
      let start = *starts.last().expect("unsorted row has a start");
      segments[start..].sort_by_key(|m| m.generated_column);
    }
    starts.push(segments.len());
    Self {
      segments,
      starts,
      cursor: 0,
    }
  }

  fn trace(&mut self, line: u32, column: u32) -> Option<Mapping> {
    let &[start, end] = self
      .starts
      .get(line.checked_sub(1)? as usize..)?
      .first_chunk()?;
    let row = &self.segments[start..end];
    let mut i = self.cursor;
    if i < row.len() && row[i].generated_column <= column {
      if i + 1 == row.len() || row[i + 1].generated_column > column {
        return Some(row[i]);
      }
      i += 1;
      if i + 1 == row.len() || row[i + 1].generated_column > column {
        self.cursor = i;
        return Some(row[i]);
      }
    }
    self.cursor = row
      .partition_point(|m| m.generated_column <= column)
      .checked_sub(1)?;
    Some(row[self.cursor])
  }
}

/// Index line starts once. ASCII columns are byte offsets; for other lines
/// record only the characters where UTF-8 and UTF-16 widths differ.
struct TextLines<'a> {
  lines: Vec<&'a str>,
  ascii: bool,
  wide: FxHashMap<usize, Vec<(usize, usize)>>,
}

impl<'a> TextLines<'a> {
  fn new(text: &'a str) -> Self {
    Self {
      lines: text.split_inclusive('\n').collect(),
      ascii: text.is_ascii(),
      wide: FxHashMap::default(),
    }
  }

  fn slice(&mut self, line: u32, column: u32, len: u32) -> Option<&'a str> {
    let row = line.checked_sub(1)? as usize;
    let text = *self.lines.get(row)?;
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
    let byte = |col| {
      let n = wide.partition_point(|&(end, _)| end <= col);
      col + n.checked_sub(1).map_or(0, |i| wide[i].1)
    };
    text.get(byte(start)..byte(end))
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
  let mut intermediate_lines = TextLines::new(intermediate);
  let mut original_lines: Vec<Option<TextLines<'_>>> =
    (0..input.sources().len()).map(|_| None).collect();
  let mut index = InputMappings::new(input);
  let mut source_ids = vec![None; input.sources().len()];
  let mut sources = Vec::new();
  let mut contents = Vec::new();
  let mut names = Vec::new();
  let mut name_ids = FxHashMap::<&str, u32>::default();
  let mut lines = generated.split('\n');
  let last = lines.next_back().unwrap_or_default();
  let end = (
    lines.count() as u32 + 1,
    rspack_sources::utf16_len(last) as u32,
  );
  let mappings = encode_mappings(outer.take_while(|&(line, col, ..)| (line, col) < end).map(
    |(generated_line, generated_column, line, column, outer_name)| {
      let original = index.trace(line, column).and_then(|segment| {
        let mut location = segment.original?;
        let id = location.source_index as usize;
        location.source_index = *source_ids.get_mut(id)?.get_or_insert_with(|| {
          let next = sources.len() as u32;
          sources.push(input.sources()[id].clone());
          contents.push(input.get_source_content(id).cloned());
          next
        });
        let offset = column - segment.generated_column;
        let mut name = location.name_index.and_then(|i| input.get_name(i as usize));
        if (offset != 0 || (name.is_none() && outer_name.is_some()))
          && let Some(content) = input.get_source_content(id)
        {
          let original = original_lines[id].get_or_insert_with(|| TextLines::new(content));
          if offset != 0
            && let Some(prefix) =
              original.slice(location.original_line, location.original_column, offset)
            && intermediate_lines.slice(line, segment.generated_column, offset) == Some(prefix)
          {
            location.original_column += offset;
            name = None;
          }
          if name.is_none() {
            name = outer_name.filter(|text| {
              original.slice(
                location.original_line,
                location.original_column,
                rspack_sources::utf16_len(text) as u32,
              ) == Some(*text)
            });
          }
        }
        location.name_index = name.map(|name| {
          *name_ids.entry(name).or_insert_with(|| {
            let next = names.len() as u32;
            names.push(BytesStr::from_str_slice(name));
            next
          })
        });
        Some(location)
      });
      Mapping {
        generated_line,
        generated_column,
        original,
      }
    },
  ));
  (!mappings.is_empty()).then(|| SourceMap::new(mappings.into(), sources, contents, names))
}
