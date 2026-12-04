use bytes_str::BytesStr;
use serde::Serialize;
use smallvec::SmallVec;

use crate::{
  BoxSource, CachedSource, ConcatSource, MapOptions, OriginalSource, ReplaceSource, Result, Source,
  SourceMap, SourceMapSource,
  helpers::{get_generated_rope_info, get_map_with_generated_info},
  source::is_generated_only,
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
}

/// A regular source map and its position within an index source map.
#[derive(Serialize)]
pub struct SourceMapSection {
  /// The generated position where this section starts.
  pub offset: SectionOffset,
  /// The map relative to the start of this section.
  pub map: SourceMap,
}

/// An ordered set of independent maps with their generated offsets.
pub struct IndexSourceMap {
  sections: SmallVec<[SourceMapSection; 1]>,
}

impl IndexSourceMap {
  /// Collect independent sections from a source tree.
  pub fn from_source(source: &dyn Source, options: &MapOptions) -> Option<Self> {
    if !options.columns {
      return None;
    }
    let leaves = Self::section_sources(source)?;
    Self::from_parts(
      leaves.len(),
      leaves.into_iter().map(|input| input.collect(options)),
    )
  }

  /// Find independent sources in generated order without computing mappings.
  pub fn section_sources(source: &dyn Source) -> Option<Vec<IndexSourceMapInput<'_>>> {
    let concat = unwrap_cached(source)
      .as_any()
      .downcast_ref::<ConcatSource>()?;
    section_sources(concat.children())
  }

  /// Assemble local maps and unmapped extents in generated order.
  /// Returns `None` when the caller should use the regular map.
  pub fn from_parts(
    part_count: usize,
    parts: impl IntoIterator<Item = IndexSourceMapPart>,
  ) -> Option<Self> {
    let mut sections = Vec::with_capacity(part_count);
    let mut offset = SectionOffset::default();
    let mut active = false;
    let mut mapped_sections = 0;
    for IndexSourceMapPart { map, end } in parts {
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
    if mapped_sections < 2
      && !matches!(sections.as_slice(), [section] if section.offset == SectionOffset::default())
    {
      return None;
    }
    let mut sections = SmallVec::from_vec(sections);
    if sections.len() == 1 {
      sections.shrink_to_fit();
    }
    Some(Self { sections })
  }

  /// Get the sections in generated order.
  pub fn sections(&self) -> &[SourceMapSection] {
    &self.sections
  }

  /// Extract a single map whose mappings already use asset-relative coordinates.
  pub fn into_regular(mut self) -> Option<SourceMap> {
    if self.sections.len() == 1 {
      self.sections.pop().map(|section| section.map)
    } else {
      None
    }
  }

  pub(crate) fn into_sections(self) -> Vec<SourceMapSection> {
    self.sections.into_vec()
  }

  /// Update metadata within each section's map without changing section positions.
  pub fn section_maps_mut(&mut self) -> impl Iterator<Item = &mut SourceMap> {
    self.sections.iter_mut().map(|section| &mut section.map)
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

fn collect_leaves<'a>(source: &'a dyn Source, leaves: &mut Vec<IndexSourceMapInput<'a>>) {
  let source = unwrap_cached(source);
  if let Some(concat) = source.as_any().downcast_ref::<ConcatSource>() {
    for child in concat.children() {
      collect_leaves(child.as_ref(), leaves);
    }
  } else {
    leaves.push(IndexSourceMapInput::new(source));
  }
}

fn section_sources(children: &[BoxSource]) -> Option<Vec<IndexSourceMapInput<'_>>> {
  let mut leaves = Vec::with_capacity(children.len());
  for child in children {
    collect_leaves(child.as_ref(), &mut leaves);
  }
  (leaves
    .iter()
    .filter(|input| matches!(input, IndexSourceMapInput::Streamed(_)))
    .take(2)
    .count()
    == 2)
    .then_some(leaves)
}

/// The work needed to collect a section of an index source map.
pub enum IndexSourceMapInput<'a> {
  /// A known generated-only node. Only its generated extent is needed.
  Generated(&'a dyn Source),
  /// A node that needs to be streamed to determine its mappings and extent.
  Streamed(&'a dyn Source),
}

/// Input sizes for estimating the work of streaming a section.
pub struct SectionWork {
  /// Bytes in the input code.
  pub code_bytes: usize,
  /// Bytes in the existing mappings to be decoded.
  pub mapping_bytes: usize,
  /// Number of recorded replacements.
  pub replacements: usize,
  /// Whether the mappings are generated from the input code.
  pub tokenize: bool,
}

impl<'a> IndexSourceMapInput<'a> {
  /// Plan collection without generating a map.
  pub fn new(source: &'a dyn Source) -> Self {
    if is_generated_only(source) {
      Self::Generated(source)
    } else {
      Self::Streamed(source)
    }
  }

  /// Read the sizes already available on a streamed source.
  pub fn work_hint(&self) -> Option<SectionWork> {
    let Self::Streamed(mut source) = *self else {
      return None;
    };
    let mut replacements = 0usize;
    loop {
      let inner = unwrap_cached(source).as_any();
      if let Some(replace) = inner.downcast_ref::<ReplaceSource>() {
        replacements = replacements.saturating_add(replace.replacements().len());
        source = replace.inner().as_ref();
      } else if let Some(mapped) = inner.downcast_ref::<SourceMapSource>() {
        let outer = mapped.source_map().mappings().len();
        let inner = mapped
          .inner_source_map()
          .map_or(0, |map| map.mappings().len());
        return Some(SectionWork {
          code_bytes: mapped.value().len(),
          mapping_bytes: outer.saturating_add(inner),
          replacements,
          tokenize: false,
        });
      } else {
        return inner
          .downcast_ref::<OriginalSource>()
          .map(|original| SectionWork {
            code_bytes: original.value().len(),
            mapping_bytes: 0,
            replacements,
            tokenize: true,
          });
      }
    }
  }

  /// Collect mappings and the generated extent in one traversal.
  pub fn collect(&self, options: &MapOptions) -> IndexSourceMapPart {
    let (map, end) = match self {
      Self::Generated(source) => (None, get_generated_rope_info(*source)),
      Self::Streamed(source) => {
        get_map_with_generated_info(source.stream_chunks().as_ref(), options)
      }
    };
    IndexSourceMapPart {
      map,
      end: SectionOffset {
        line: end.generated_line - 1,
        column: end.generated_column,
      },
    }
  }
}

/// A local mapping and generated extent, before assigning an asset-relative offset.
pub struct IndexSourceMapPart {
  map: Option<SourceMap>,
  end: SectionOffset,
}
