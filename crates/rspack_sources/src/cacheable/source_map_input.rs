use std::hash::{Hash, Hasher};

use bytes_str::BytesStr;
use rustc_hash::{FxHashMap, FxHasher};

use crate::{
  CachedSource, ConcatSource, OriginalSource, ReplaceSource, Source, SourceMap, SourceMapSource,
  source_map::shared_slice,
};

const MISSING: u32 = u32::MAX;
const EMPTY: u32 = u32::MAX - 1;

/// Inputs for validating a composed map and restoring its source text.
pub struct SourceMapInput<'a> {
  pub hash: u64,
  contents: Vec<&'a BytesStr>,
}

impl<'a> SourceMapInput<'a> {
  pub fn new(source: &'a dyn Source, collect_contents: bool) -> Option<Self> {
    // Pass-through maps are already available by shallow clone.
    if let Some(source) = source.as_any().downcast_ref::<SourceMapSource>()
      && source.inner_source_map().is_none()
    {
      return None;
    }
    Some(Self::from_source(source, collect_contents))
  }

  /// Index input text even for pass-through maps when a consumer produces a new map.
  pub fn from_source(source: &'a dyn Source, collect_contents: bool) -> Self {
    let mut hash = FxHasher::default();
    source.update_hash(&mut hash);
    let mut contents = Vec::new();
    visit_inputs(source, &mut hash, collect_contents.then_some(&mut contents));
    Self {
      hash: hash.finish(),
      contents,
    }
  }

  /// Store positions in the input graph, never pointers or copies of the source text.
  pub fn content_indices(&self, map: &SourceMap) -> Option<Vec<u32>> {
    let mut indices = FxHashMap::with_capacity_and_hasher(self.contents.len(), Default::default());
    for (index, text) in self.contents.iter().enumerate() {
      indices.entry((text.as_ptr(), text.len())).or_insert(index);
    }
    map
      .sources_content()
      .iter()
      .map(|content| match content {
        None => Some(MISSING),
        Some(text) if text.is_empty() => Some(EMPTY),
        Some(text) => {
          let index = *indices.get(&(text.as_ptr(), text.len()))?;
          u32::try_from(index).ok().filter(|&index| index < EMPTY)
        }
      })
      .collect()
  }

  pub fn restore_contents(&self, map: &mut SourceMap, indices: &[u32]) -> Option<()> {
    // Validate before constructing the shared slice so no temporary Vec is needed.
    if indices
      .iter()
      .any(|&i| i < EMPTY && i as usize >= self.contents.len())
    {
      return None;
    }
    map.sources_content = shared_slice(indices.iter().map(|&index| match index {
      MISSING => None,
      EMPTY => Some(BytesStr::default()),
      index => Some(self.contents[index as usize].clone()),
    }));
    Some(())
  }
}

// Collect the text handles in the same walk that hashes additional map inputs.
fn visit_inputs<'a>(
  source: &'a dyn Source,
  hash: &mut FxHasher,
  mut contents: Option<&mut Vec<&'a BytesStr>>,
) {
  let any = source.as_any();
  if let Some(source) = any.downcast_ref::<ConcatSource>() {
    for child in source.children() {
      visit_inputs(child.as_ref(), hash, contents.as_deref_mut());
    }
  } else if let Some(source) = any.downcast_ref::<ReplaceSource>() {
    visit_inputs(source.inner().as_ref(), hash, contents);
  } else if let Some(source) = any.downcast_ref::<CachedSource>() {
    visit_inputs(source.inner().as_ref(), hash, contents);
  } else if let Some(source) = any.downcast_ref::<SourceMapSource>() {
    // The general Source hash omits the intermediate name used for composition and debug ID.
    if source.inner_source_map().is_some() {
      source.name().hash(hash);
    }
    source.source_map().get_debug_id().hash(hash);
    if let Some(contents) = contents {
      for map in std::iter::once(source.source_map()).chain(source.inner_source_map()) {
        contents.extend(map.sources_content().iter().flatten());
      }
      contents.extend(source.original_source());
    }
  } else if let Some(contents) = contents
    && let Some(source) = any.downcast_ref::<OriginalSource>()
  {
    contents.push(source.shared_value());
  }
}
