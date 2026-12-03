use bytes_str::BytesStr;
use rayon::prelude::*;
use serde::Serialize;

use crate::{
  BoxSource, CachedSource, ConcatSource, MapOptions, Result, Source, SourceMap,
  helpers::get_map_with_generated_info, utf16_len,
};

/// A zero-based generated position in an index source map.
#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SectionOffset {
  /// The generated line.
  pub line: u32,
  /// The generated column in UTF-16 code units.
  pub column: u32,
}

impl SectionOffset {
  fn append(&mut self, end: Self) {
    if end.line == 0 {
      self.column += end.column;
    } else {
      self.line += end.line;
      self.column = end.column;
    }
  }

  fn advance(&mut self, text: &str) {
    if let Some(last) = memchr::memrchr(b'\n', text.as_bytes()) {
      self.line += 1 + memchr::memchr_iter(b'\n', &text.as_bytes()[..last]).count() as u32;
      self.column = utf16_len(&text[last + 1..]) as u32;
    } else {
      self.column += utf16_len(text) as u32;
    }
  }
}

/// A regular source map and its position within an index source map.
#[derive(Serialize)]
pub struct SourceMapSection {
  /// The generated position where this section starts.
  pub offset: SectionOffset,
  /// The map relative to the start of this section.
  pub map: SourceMap,
}

enum Sections {
  Single(SourceMapSection),
  Multiple(Vec<SourceMapSection>),
}

/// An ordered set of independent maps with their generated offsets.
pub struct IndexSourceMap {
  sections: Sections,
}

impl IndexSourceMap {
  pub(crate) fn from_regular(map: SourceMap) -> Self {
    Self {
      sections: Sections::Single(SourceMapSection {
        offset: SectionOffset::default(),
        map,
      }),
    }
  }

  pub(crate) fn from_children(children: &[BoxSource], options: &MapOptions) -> Option<Self> {
    let mut sections = collect_sections(children, options)?;
    if sections.len() == 1 {
      return Some(Self::from_regular(sections.pop().expect("one section").map));
    }
    Some(Self {
      sections: Sections::Multiple(sections),
    })
  }

  /// Get the sections in generated order.
  pub fn sections(&self) -> &[SourceMapSection] {
    match &self.sections {
      Sections::Single(section) => std::slice::from_ref(section),
      Sections::Multiple(sections) => sections,
    }
  }

  /// Extract a single map whose mappings already use asset-relative coordinates.
  pub fn into_regular(self) -> Option<SourceMap> {
    match self.sections {
      Sections::Single(section) => Some(section.map),
      Sections::Multiple(_) => None,
    }
  }

  pub(crate) fn into_sections(self) -> Vec<SourceMapSection> {
    match self.sections {
      Sections::Single(section) => vec![section],
      Sections::Multiple(sections) => sections,
    }
  }

  /// Update metadata within each section's map without changing section positions.
  pub fn section_maps_mut(&mut self) -> impl Iterator<Item = &mut SourceMap> {
    let sections = match &mut self.sections {
      Sections::Single(section) => std::slice::from_mut(section),
      Sections::Multiple(sections) => sections.as_mut_slice(),
    };
    sections.iter_mut().map(|section| &mut section.map)
  }

  /// Serialize with optional asset metadata, using a regular map for a single section.
  pub fn to_json(&self, file: Option<&str>, debug_id: Option<&str>) -> Result<String> {
    if let [section] = self.sections() {
      if file.is_none() && debug_id.is_none() {
        return Ok(section.map.to_json());
      }
      let mut map = section.map.clone();
      if let Some(file) = file {
        map.set_file(Some(BytesStr::from_str_slice(file)));
      }
      if let Some(debug_id) = debug_id {
        map.set_debug_id(Some(BytesStr::from_str_slice(debug_id)));
      }
      return Ok(map.to_json());
    }

    // Include space for each section's offset and the outer map fields.
    let capacity = 64
      + file.map_or(0, str::len)
      + debug_id.map_or(0, str::len)
      + self
        .sections()
        .iter()
        .map(|section| 60 + section.map.json_size_hint())
        .sum::<usize>();
    let mut buffer = Vec::with_capacity(capacity);
    write_index_header(&mut buffer, file, debug_id)?;
    for (index, section) in self.sections().iter().enumerate() {
      write_section_header(&mut buffer, index, &section.offset)?;
      section.map.write_json(&mut buffer)?;
      buffer.push(b'}');
    }
    buffer.extend_from_slice(b"]}");
    // SAFETY: All writes use UTF-8 strings or the JSON serializer.
    #[allow(unsafe_code)]
    Ok(unsafe { String::from_utf8_unchecked(buffer) })
  }
}

pub(crate) fn write_index_header(
  buffer: &mut Vec<u8>,
  file: Option<&str>,
  debug_id: Option<&str>,
) -> Result<()> {
  buffer.extend_from_slice(b"{\"version\":3");
  if let Some(file) = file {
    buffer.extend_from_slice(b",\"file\":");
    simd_json::to_writer(&mut *buffer, file)?;
  }
  if let Some(debug_id) = debug_id {
    buffer.extend_from_slice(b",\"debugId\":");
    simd_json::to_writer(&mut *buffer, debug_id)?;
  }
  buffer.extend_from_slice(b",\"sections\":[");
  Ok(())
}

pub(crate) fn write_section_header(
  buffer: &mut Vec<u8>,
  index: usize,
  offset: &SectionOffset,
) -> Result<()> {
  if index != 0 {
    buffer.push(b',');
  }
  buffer.extend_from_slice(b"{\"offset\":");
  simd_json::to_writer(&mut *buffer, offset)?;
  buffer.extend_from_slice(b",\"map\":");
  Ok(())
}

fn unwrap_cached(mut source: &dyn Source) -> &dyn Source {
  while let Some(cached) = source.as_any().downcast_ref::<CachedSource>() {
    source = cached.inner().as_ref();
  }
  source
}

fn leaves<'a>(source: &'a dyn Source, parts: &mut Vec<&'a dyn Source>) {
  let source = unwrap_cached(source);
  if let Some(concat) = source.as_any().downcast_ref::<ConcatSource>() {
    for child in concat.children() {
      leaves(child.as_ref(), parts);
    }
  } else {
    parts.push(source);
  }
}

/// Keep section boundaries only where the source graph still has independent children.
/// Transforms such as replacements and composed loader maps stay within a single child.
fn collect_sections(children: &[BoxSource], options: &MapOptions) -> Option<Vec<SourceMapSection>> {
  let mut parts = Vec::with_capacity(children.len());
  for child in children {
    leaves(child.as_ref(), &mut parts);
  }
  if parts.iter().filter(|part| part.mapped()).take(2).count() < 2 {
    return None;
  }

  let parts = parts
    .into_par_iter()
    .map(|part| {
      if part.mapped() {
        let (map, end) = get_map_with_generated_info(part.stream_chunks().as_ref(), options);
        (
          map,
          SectionOffset {
            line: end.generated_line - 1,
            column: end.generated_column,
          },
        )
      } else {
        let mut end = SectionOffset::default();
        part.rope(&mut |text| end.advance(text));
        (None, end)
      }
    })
    .collect::<Vec<_>>();

  let mut sections = Vec::with_capacity(parts.len());
  let mut offset = SectionOffset::default();
  let mut active = false;
  let mut mapped_sections = 0;
  for (map, end) in parts {
    if end == SectionOffset::default() {
      continue;
    }
    if let Some(map) = map {
      sections.push(SourceMapSection { offset, map });
      active = true;
      mapped_sections += 1;
    } else if active {
      // A same-line gap needs a generated-only segment to end the previous mapping.
      if offset.column != 0 {
        sections.push(SourceMapSection {
          offset,
          map: SourceMap::new(BytesStr::from_static("A"), vec![], vec![], vec![]),
        });
      }
      active = false;
    }
    offset.append(end);
  }
  // A single section can be serialized directly only if its mappings already
  // use asset-relative coordinates. Otherwise Source::map applies the offset.
  (mapped_sections > 1
    || matches!(sections.as_slice(), [section] if section.offset == SectionOffset::default()))
  .then_some(sections)
}
