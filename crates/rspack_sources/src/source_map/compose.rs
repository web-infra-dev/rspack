use bytes_str::BytesStr;

use super::{Mapping, SourceMap, shared_slice};
use crate::encoder::FullMappingsEncoder;

impl SourceMap {
  /// Compose `outer` (generated → intermediate) with `self` (intermediate →
  /// original), yielding a map from generated to original positions.
  /// Outer mappings must be in generated order and refer to the intermediate
  /// source described by `self`. Their name IDs index `outer_names`.
  pub fn compose(
    &self,
    outer: impl Iterator<Item = Mapping>,
    outer_names: impl ExactSizeIterator<Item = BytesStr>,
  ) -> Self {
    let mut inner = Vec::with_capacity(self.mappings().len() / 5);
    inner.extend(self.decoded_mappings());
    let mut encoder = FullMappingsEncoder::new();
    remap_tokens(&inner, outer, self.names().len() as u32, |token| {
      encoder.encode_segment(&token);
    });

    let names = if outer_names.len() == 0 {
      self.names.clone()
    } else {
      let mut names = Vec::with_capacity(self.names().len() + outer_names.len());
      names.extend_from_slice(self.names());
      names.extend(outer_names);
      shared_slice(names.into_iter())
    };
    Self {
      version: 3,
      sources: self.sources.clone(),
      sources_content: self.sources_content.clone(),
      names,
      mappings: encoder.drain().into(),
      file: None,
      source_root: None,
      ignore_list: None,
      debug_id: None,
    }
  }
}

/// Specialize Rolldown's `collapse_sourcemaps` to a chain of two maps.
/// Index its tokens by generated line once, then trace the outer map in order.
fn remap_tokens(
  inner: &[Mapping],
  outer: impl Iterator<Item = Mapping>,
  name_offset: u32,
  mut emit: impl FnMut(Mapping),
) {
  let mut rows: Vec<&[Mapping]> = vec![&[]; inner.last().map_or(0, |m| m.generated_line as usize)];
  for row in inner.chunk_by(|a, b| a.generated_line == b.generated_line) {
    rows[row[0].generated_line as usize - 1] = row;
  }

  let mut line = 0;
  let mut has_mapping = false;
  let mut is_mapped = false;
  let mut leading_unmapped = None;
  for mut token in outer {
    if token.generated_line != line {
      line = token.generated_line;
      has_mapping = false;
      is_mapped = false;
      leading_unmapped = None;
    }

    token.original = token.original.and_then(|original| {
      let row = *rows.get(original.original_line.checked_sub(1)? as usize)?;
      let segment = find_segment(row, original.original_column)?;
      let mut traced = segment.original?;
      traced.name_index = traced
        .name_index
        .or_else(|| original.name_index.map(|id| name_offset + id));
      Some(traced)
    });

    if token.original.is_some() {
      if let Some(leading) = leading_unmapped.take() {
        emit(leading);
      }
      emit(token);
      has_mapping = true;
      is_mapped = true;
    } else if is_mapped {
      emit(token);
      is_mapped = false;
    } else if !has_mapping && leading_unmapped.is_none() {
      // Keep a leading gap only if a mapped segment follows on this line.
      leading_unmapped = Some(token);
    }
  }
}

/// At an exact column Rolldown chooses the first duplicate. Otherwise it takes
/// the predecessor, clamping queries before the first column to that segment.
fn find_segment(row: &[Mapping], column: u32) -> Option<&Mapping> {
  let index = match row.binary_search_by_key(&column, |m| m.generated_column) {
    Ok(mut index) => {
      while index > 0 && row[index - 1].generated_column == column {
        index -= 1;
      }
      index
    }
    Err(index) => index.saturating_sub(1),
  };
  row.get(index)
}
