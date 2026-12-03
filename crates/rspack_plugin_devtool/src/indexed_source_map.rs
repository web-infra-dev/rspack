use rayon::prelude::*;
use rspack_core::rspack_sources::{
  CachedSource, ConcatSource, MapOptions, Source, SourceMap,
  stream_chunks::get_map_with_generated_info, utf16_len,
};
use serde::Serialize;

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize)]
struct Offset {
  line: u32,
  column: u32,
}

impl Offset {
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

#[derive(Serialize)]
pub(crate) struct Section {
  offset: Offset,
  pub(crate) map: SourceMap,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IndexedSourceMap<'a> {
  pub(crate) version: u8,
  pub(crate) file: &'a str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) debug_id: Option<&'a str>,
  pub(crate) sections: &'a [Section],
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
pub(crate) fn collect_sections(source: &dyn Source, options: &MapOptions) -> Option<Vec<Section>> {
  let source = unwrap_cached(source);
  source.as_any().downcast_ref::<ConcatSource>()?;

  let mut parts = Vec::new();
  leaves(source, &mut parts);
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
          Offset {
            line: end.generated_line - 1,
            column: end.generated_column,
          },
        )
      } else {
        let mut end = Offset::default();
        part.rope(&mut |text| end.advance(text));
        (None, end)
      }
    })
    .collect::<Vec<_>>();

  let mut sections = Vec::with_capacity(parts.len());
  let mut offset = Offset::default();
  let mut active = false;
  let mut mapped_sections = 0;
  for (map, end) in parts {
    if end == Offset::default() {
      continue;
    }
    if let Some(map) = map {
      sections.push(Section { offset, map });
      active = true;
      mapped_sections += 1;
    } else if active {
      // End queries into the previous child's mappings at the start of generated-only text.
      sections.push(Section {
        offset,
        map: SourceMap::new("".into(), vec![], vec![], vec![]),
      });
      active = false;
    }
    offset.append(end);
  }
  (mapped_sections > 1).then_some(sections)
}
