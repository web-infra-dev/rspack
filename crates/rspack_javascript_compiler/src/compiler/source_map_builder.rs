use std::borrow::Cow;

use bytes_str::BytesStr;
use rspack_sources::SourceMap;
use rspack_util::fx_hash::{FxIndexMap, FxIndexSet};
use rustc_hash::FxHashSet;

/// Intern sources and names in the order they first appear in the output.
#[derive(Default)]
pub(super) struct SourceMapBuilder<'a> {
  sources: FxIndexMap<BytesStr, Option<BytesStr>>,
  names: FxIndexSet<&'a str>,
  ignore_list: FxHashSet<u32>,
}

impl<'a> SourceMapBuilder<'a> {
  pub(super) fn add_source(&mut self, source: BytesStr, content: Option<BytesStr>) -> u32 {
    let entry = self.sources.entry(source);
    let index = entry.index();
    entry.or_insert(content);
    index as u32
  }

  pub(super) fn add_name(&mut self, name: &'a str) -> u32 {
    self.names.insert_full(name).0 as u32
  }

  pub(super) fn add_to_ignore_list(&mut self, index: u32) {
    self.ignore_list.insert(index);
  }

  pub(super) fn into_source_map(self, mappings: String) -> SourceMap {
    let (sources, contents) = self.sources.into_iter().unzip();
    let names = self
      .names
      .into_iter()
      .map(BytesStr::from_str_slice)
      .collect();
    let mut map = SourceMap::new(mappings.into(), sources, contents, names);
    if !self.ignore_list.is_empty() {
      let mut ignored = Vec::from_iter(self.ignore_list);
      ignored.sort_unstable();
      map.set_ignore_list(Some(Cow::Owned(ignored)));
    }
    map
  }
}
