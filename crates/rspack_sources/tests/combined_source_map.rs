//! Combining a source map with the map of its original source.

use rspack_sources::{MapOptions, Source, SourceMap, SourceMapSource, SourceMapSourceOptions};

#[test]
fn ignores_outer_name_index_without_an_entry() {
  // The outer mapping refers to name 0, but the outer map has no names.
  let source = SourceMapSource::new(SourceMapSourceOptions {
    value: "a",
    name: "middle.js",
    source_map: SourceMap::new(
      "AAAAA".into(),
      vec!["middle.js".into()],
      vec![Some("x".into())],
      vec![],
    ),
    original_source: Some("x".into()),
    inner_source_map: Some(SourceMap::new(
      "AAAA".into(),
      vec!["original.js".into()],
      vec![Some("x".into())],
      vec![],
    )),
    remove_original_source: true,
  });

  let map = source
    .map(&MapOptions::new(true))
    .expect("should have a source map");
  assert_eq!(map.mappings(), "AAAA");
  assert_eq!(map.sources().len(), 1);
  assert_eq!(map.sources()[0].as_str(), "original.js");
  assert!(map.names().is_empty());
}
