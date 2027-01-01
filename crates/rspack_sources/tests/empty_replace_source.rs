//! A `ReplaceSource` without edits must stream the same mappings as one that takes the general
//! path, whichever reader fills a `CachedSource` first.

use rspack_sources::{
  BoxSource, CachedSource, ConcatSource, MapOptions, OriginalSource, RawStringSource,
  ReplaceSource, Source, SourceExt, SourceMap, SourceMapSource, SourceMapSourceOptions,
  WithoutOriginalOptions,
};

fn source_map(
  mappings: &'static str,
  source: &'static str,
  content: &'static str,
  names: &[&'static str],
) -> SourceMap {
  SourceMap::new(
    mappings.into(),
    vec![source.into()],
    vec![Some(content.into())],
    names.iter().map(|name| (*name).into()).collect::<Vec<_>>(),
  )
}

fn mapped(value: &'static str, mappings: &'static str, names: &[&'static str]) -> SourceMapSource {
  SourceMapSource::new(WithoutOriginalOptions {
    value: value.to_string(),
    name: "x.js".to_string(),
    source_map: source_map(mappings, "x.js", value, names),
  })
}

fn mappings(source: &dyn Source) -> String {
  let map = source.map(&MapOptions::new(true)).expect("should have map");
  map.mappings().to_owned()
}

fn with_tail(source: &CachedSource) -> ConcatSource {
  let tail: BoxSource = RawStringSource::from(";").boxed();
  ConcatSource::new([source.clone().boxed(), tail])
}

/// Mappings when the cache is cold, and when a reader with an edit has already filled it.
fn cold_and_warm(create: impl Fn() -> CachedSource) -> [String; 2] {
  let cold = mappings(&with_tail(&create()));

  let shared = create();
  let mut edited = ReplaceSource::new(shared.clone());
  edited.replace_static(0, 1, "r", None);
  let _ = edited.map(&MapOptions::new(true));

  [cold, mappings(&with_tail(&shared))]
}

#[test]
fn drops_spans_without_text() {
  // Two segments at one generated column.
  let result =
    cold_and_warm(|| CachedSource::new(ReplaceSource::new(mapped("xy", "AAAA,AAAC", &[]))));
  assert_eq!(result, ["AAAC,E", "AAAC,E"]);

  // A segment at the end of the text and another on a line past it.
  let shared = CachedSource::new(ReplaceSource::new(mapped("xy", "AAAA,E;A", &[])));
  let output = ConcatSource::new([shared.boxed(), OriginalSource::new("z", "b.js").boxed()]);
  assert_eq!(mappings(&output), "AAAA,ECAA");
  assert_eq!(mappings(&output), "AAAA,ECAA");
}

#[test]
fn clears_name_indices_without_an_entry() {
  let output = ConcatSource::new([ReplaceSource::new(mapped("x", "AAAAC", &["x"]))]);
  assert_eq!(mappings(&output), "AAAA");
}

#[test]
fn other_readers_keep_boundaries_without_text() {
  // UTF-16 columns 1 and 2 round down to the same byte offset.
  let result = cold_and_warm(|| CachedSource::new(mapped("x😀", "AAAA,C,C", &[])));
  assert_eq!(result, ["AAAA,C", "AAAA,C"]);

  // The inner map ends its last mapping at the end of the text, so `b` stays unmapped.
  let combined = SourceMapSource::new(SourceMapSourceOptions {
    value: "ab".to_string(),
    name: "middle.js".to_string(),
    source_map: source_map("AAAA,CAAE", "middle.js", "xy", &[]),
    original_source: Some("xy".into()),
    inner_source_map: Some(source_map("AAAA,E;A", "original.js", "xy", &[])),
    remove_original_source: true,
  });
  assert_eq!(mappings(&combined), "AAAA,C");
}
