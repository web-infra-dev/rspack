#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use criterion::Bencher;
use rspack_sources::{DevToolMapSource, ReplaceSource, Source, SourceMap};

const ANTD_MIN_JS_MAP: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/antd-mini/antd.min.js.map"
));

pub fn benchmark_parse_source_map_from_json(b: &mut Bencher) {
  b.iter(|| std::hint::black_box(SourceMap::from_json(ANTD_MIN_JS_MAP.to_string()).unwrap()))
}

pub fn benchmark_source_map_to_json(b: &mut Bencher) {
  let source_map = SourceMap::from_json(ANTD_MIN_JS_MAP.to_string()).unwrap();
  b.iter(|| source_map.to_json())
}

pub fn benchmark_dev_tool_map_buffer(b: &mut Bencher) {
  let source = DevToolMapSource::new(SourceMap::from_json(ANTD_MIN_JS_MAP.to_string()).unwrap());
  b.iter(|| source.buffer())
}

pub fn benchmark_dev_tool_map_large_entry(b: &mut Bencher) {
  // The second entry dominates the map and grows by more than 10% when escaped.
  let map = SourceMap::new(
    "AAAA".into(),
    vec!["index.js".into(), "labels.js".into()],
    vec![
      Some("a".repeat(44 * 1024).into()),
      Some(r#""field":"my local label","#.repeat(96 * 1024).into()),
    ],
    vec![],
  );
  let source = DevToolMapSource::new(map);
  b.iter(|| source.buffer())
}

pub fn benchmark_dev_tool_map_hash_replacement(b: &mut Bencher) {
  let mut map = SourceMap::from_json(ANTD_MIN_JS_MAP.to_string()).unwrap();
  map.set_file(Some("antd.aabbccdd.js".into()));
  let source = DevToolMapSource::new(map);
  let offset = source
    .source()
    .into_string_lossy()
    .find("aabbccdd")
    .unwrap() as u32;
  let mut edited = ReplaceSource::new(source);
  edited.replace_static(offset, offset + 8, "12345678", None);
  b.iter(|| edited.buffer())
}
