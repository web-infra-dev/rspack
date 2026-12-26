#![allow(missing_docs)]
#![allow(clippy::zero_sized_map_values)]

#[path = "rspack_sources_complex_replace_source.rs"]
mod bench_complex_replace_source;
#[path = "rspack_sources_source_map.rs"]
mod bench_source_map;
#[path = "rspack_sources_repetitive_react_components.rs"]
mod repetitive_react_components;

use std::collections::HashMap;

use bench_complex_replace_source::{
  benchmark_complex_replace_source_map,
  benchmark_complex_replace_source_map_cached_source_stream_chunks,
  benchmark_complex_replace_source_size, benchmark_complex_replace_source_source,
};
use bench_source_map::{benchmark_parse_source_map_from_json, benchmark_source_map_to_json};
use criterion::Bencher;
use repetitive_react_components::REPETITIVE_1K_REACT_COMPONENTS_SOURCE;
use rspack_benchmark::Criterion;
use rspack_sources::{
  BoxSource, CachedSource, ConcatSource, MapOptions, RawStringSource, Source, SourceExt, SourceMap,
  SourceMapSource, SourceMapSourceOptions,
};

const HELLOWORLD_JS: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/transpile-minify/files/helloworld.js"
));
const HELLOWORLD_JS_MAP: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/transpile-minify/files/helloworld.js.map"
));
const HELLOWORLD_MIN_JS: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/transpile-minify/files/helloworld.min.js"
));
const HELLOWORLD_MIN_JS_MAP: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/transpile-minify/files/helloworld.min.js.map"
));
const BUNDLE_JS: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/transpile-rollup/files/bundle.js"
));
const BUNDLE_JS_MAP: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/transpile-rollup/files/bundle.js.map"
));

fn concat_map_fixture() -> ConcatSource {
  let sms_minify = SourceMapSource::new(SourceMapSourceOptions {
    value: HELLOWORLD_MIN_JS,
    // The outer map names the intermediate source, before minification.
    name: "helloworld.js",
    source_map: SourceMap::from_json(HELLOWORLD_MIN_JS_MAP.to_string()).unwrap(),
    original_source: Some(HELLOWORLD_JS.to_string().into()),
    inner_source_map: Some(SourceMap::from_json(HELLOWORLD_JS_MAP.to_string()).unwrap()),
    remove_original_source: false,
  });

  let sms_rollup = SourceMapSource::new(SourceMapSourceOptions {
    value: BUNDLE_JS,
    name: "bundle.js",
    source_map: SourceMap::from_json(BUNDLE_JS_MAP.to_string()).unwrap(),
    original_source: None,
    inner_source_map: None,
    remove_original_source: false,
  });

  ConcatSource::new([sms_minify, sms_rollup])
}

fn benchmark_concat_generate_string(b: &mut Bencher) {
  assert!(
    concat_map_fixture()
      .map(&MapOptions::default())
      .unwrap()
      .sources()
      .iter()
      .any(|source| source.as_str() == "helloworld.mjs"),
    "the minified fixture must map back to the original module"
  );
  let concat = concat_map_fixture();

  b.iter(|| {
    concat.map(&MapOptions::default()).unwrap().to_json();
  })
}

fn benchmark_concat_generate_string_with_cache(b: &mut Bencher) {
  let cached = CachedSource::new(concat_map_fixture());

  b.iter(|| {
    cached.map(&MapOptions::default()).unwrap().to_json();
  })
}

fn benchmark_concat_cached_child_maps(b: &mut Bencher) {
  let fixture = REPETITIVE_1K_REACT_COMPONENTS_SOURCE
    .as_ref()
    .as_any()
    .downcast_ref::<ConcatSource>()
    .unwrap();
  let chunk = ConcatSource::new(fixture.children().iter().map(|child| {
    if child.mapped() {
      CachedSource::new(child.clone()).boxed()
    } else {
      child.clone()
    }
  }));
  // Rebuild the chunk map on each iteration, reusing only the module maps.
  let options = MapOptions::default();
  chunk.map(&options).unwrap();
  b.iter(|| std::hint::black_box(chunk.map(&options).unwrap()));
}

fn benchmark_cached_source_hash(b: &mut Bencher) {
  let cached = CachedSource::new(concat_map_fixture()).boxed();

  b.iter(|| {
    let mut m = HashMap::<BoxSource, ()>::new();
    m.insert(cached.clone(), ());
    let _ = std::hint::black_box(|| m.get(&cached));
    let _ = std::hint::black_box(|| m.get(&cached));
  })
}

fn benchmark_concat_source_add_many(b: &mut Bencher) {
  // Mimic rspack's concatenated_module / runtime hot path: build a ConcatSource
  // by adding many small children sequentially. 500 matches the scale of a
  // typical concatenated module (rspack chains 300+ adds per module).
  let pieces: Vec<BoxSource> = (0..500)
    .map(|i| RawStringSource::from(format!("// piece {i}\n")).boxed())
    .collect();

  b.iter(|| {
    let mut concat = ConcatSource::default();
    for piece in &pieces {
      concat.add(piece.clone());
    }
    std::hint::black_box(concat);
  })
}

fn benchmark_concat_source_add_few(b: &mut Bencher) {
  // Smaller scale: closer to runtime module assembly (~10-15 adds per chunk).
  let pieces: Vec<BoxSource> = (0..16)
    .map(|i| RawStringSource::from(format!("// piece {i}\n")).boxed())
    .collect();

  b.iter(|| {
    let mut concat = ConcatSource::default();
    for piece in &pieces {
      concat.add(piece.clone());
    }
    std::hint::black_box(concat);
  })
}

fn bench_rspack_sources(criterion: &mut Criterion) {
  let mut group = criterion.benchmark_group("rspack_sources");

  group.bench_function(
    "sources@concat_generate_string_with_cache",
    benchmark_concat_generate_string_with_cache,
  );
  group.bench_function(
    "sources@concat_generate_string",
    benchmark_concat_generate_string,
  );

  group.bench_function("sources@cached_source_hash", benchmark_cached_source_hash);
  group.bench_function(
    "sources@concat_cached_child_maps",
    benchmark_concat_cached_child_maps,
  );

  group.bench_function(
    "sources@concat_source_add_many",
    benchmark_concat_source_add_many,
  );
  group.bench_function(
    "sources@concat_source_add_few",
    benchmark_concat_source_add_few,
  );

  group.bench_function(
    "sources@complex_replace_source_map",
    benchmark_complex_replace_source_map,
  );

  group.bench_function(
    "sources@complex_replace_source_map_cached_source_stream_chunks",
    benchmark_complex_replace_source_map_cached_source_stream_chunks,
  );

  group.bench_function(
    "sources@complex_replace_source_source",
    benchmark_complex_replace_source_source,
  );

  group.bench_function(
    "sources@complex_replace_source_size",
    benchmark_complex_replace_source_size,
  );

  group.bench_function(
    "sources@parse_source_map_from_json",
    benchmark_parse_source_map_from_json,
  );

  group.bench_function("sources@source_map_to_json", benchmark_source_map_to_json);

  group.bench_function(
    "sources@repetitive_react_components_map",
    benchmark_repetitive_react_components_map,
  );

  group.bench_function(
    "sources@repetitive_react_components_source",
    benchmark_repetitive_react_components_source,
  );

  group.finish();
}

pub fn rspack_sources_benchmark(c: &mut Criterion) {
  bench_rspack_sources(c);
}

fn benchmark_repetitive_react_components_map(b: &mut Bencher) {
  let source = REPETITIVE_1K_REACT_COMPONENTS_SOURCE.clone();

  b.iter(|| {
    std::hint::black_box(source.map(&MapOptions::default()));
  });
}

fn benchmark_repetitive_react_components_source(b: &mut Bencher) {
  let source = REPETITIVE_1K_REACT_COMPONENTS_SOURCE.clone();

  b.iter(|| {
    std::hint::black_box(source.source());
  });
}
