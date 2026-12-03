use rayon::prelude::*;
use serde::Serialize;

use crate::{
  CachedSource, ConcatSource, MapOptions, Result, Source, SourceMap,
  helpers::get_map_with_generated_info, utf16_len,
};

/// A zero-based generated position in an indexed source map.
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

/// A regular source map and its position within an indexed source map.
#[derive(Serialize)]
pub struct SourceMapSection {
  /// The generated position where this section starts.
  pub offset: SectionOffset,
  /// The map relative to the start of this section.
  pub map: SourceMap,
}

/// An ordered set of independent maps for concatenated generated text.
pub struct IndexedSourceMap {
  sections: Vec<SourceMapSection>,
}

impl IndexedSourceMap {
  /// Collect separate maps from a source tree with at least two mapped segments.
  /// Column mappings are required. Cached wrappers preserve their inner concat boundaries.
  pub fn from_source(source: &dyn Source, options: &MapOptions) -> Option<Self> {
    if !options.columns {
      return None;
    }
    collect_sections(source, options).map(|sections| Self { sections })
  }

  /// Get the sections in generated order.
  pub fn sections(&self) -> &[SourceMapSection] {
    &self.sections
  }

  /// Update metadata within each section's map without changing section positions.
  pub fn section_maps_mut(&mut self) -> impl Iterator<Item = &mut SourceMap> {
    self.sections.iter_mut().map(|section| &mut section.map)
  }

  /// Serialize an index map with optional asset metadata supplied by the caller.
  pub fn to_json(&self, file: Option<&str>, debug_id: Option<&str>) -> Result<String> {
    Ok(simd_json::to_string(&IndexedSourceMapJson {
      version: 3,
      file,
      debug_id,
      sections: self.sections(),
    })?)
  }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexedSourceMapJson<'a> {
  version: u8,
  #[serde(skip_serializing_if = "Option::is_none")]
  file: Option<&'a str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  debug_id: Option<&'a str>,
  sections: &'a [SourceMapSection],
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
fn collect_sections(source: &dyn Source, options: &MapOptions) -> Option<Vec<SourceMapSection>> {
  let source = unwrap_cached(source);
  let children = source.as_any().downcast_ref::<ConcatSource>()?.children();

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
      // End queries into the previous child's mappings at the start of generated-only text.
      sections.push(SourceMapSection {
        offset,
        map: SourceMap::new("".into(), vec![], vec![], vec![]),
      });
      active = false;
    }
    offset.append(end);
  }
  (mapped_sections > 1).then_some(sections)
}
