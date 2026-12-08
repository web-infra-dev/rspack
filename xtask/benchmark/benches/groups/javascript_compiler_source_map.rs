use std::sync::Arc;

use criterion::black_box;
use rspack_benchmark::Criterion;
use rspack_javascript_compiler::{
  JavaScriptCompiler, benchmark_build_combined_source_map,
  benchmark_source_map_position_conversion,
  minify::{BoolOrDataConfig, JsMinifyOptions},
};
use rspack_sources::SourceMap;
use swc_core::common::{
  BytePos, FileName, SourceFile, SourceMap as SwcSourceMap, comments::SingleThreadedComments,
};

const ANTD_MIN_JS: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/antd-mini/antd.min.js"
));
const ANTD_MIN_JS_MAP: &str = include_str!(concat!(
  env!("CARGO_MANIFEST_DIR"),
  "/benches/fixtures/rspack_sources/antd-mini/antd.min.js.map"
));

struct SourceMapPositionBenchmark {
  file: Arc<SourceFile>,
  positions: Vec<BytePos>,
}

impl SourceMapPositionBenchmark {
  fn new(input_map: &SourceMap) -> Self {
    let line_starts = std::iter::once(0)
      .chain(ANTD_MIN_JS.match_indices('\n').map(|(index, _)| index + 1))
      .collect::<Vec<_>>();
    let mappings = input_map
      .decoded_mappings()
      .map(|mapping| {
        (
          usize::try_from(mapping.generated_line - 1).expect("generated line should fit usize"),
          mapping.generated_column,
        )
      })
      .collect::<Vec<_>>();
    let mut positions = Vec::with_capacity(mappings.len());
    let mut current_line = usize::MAX;
    let mut current_utf16_column = 0;
    let mut current_byte_column = 0;
    for (line, utf16_column) in mappings {
      if line != current_line {
        current_line = line;
        current_utf16_column = 0;
        current_byte_column = 0;
      }
      assert!(
        current_utf16_column <= utf16_column,
        "source map mappings should be ordered"
      );

      let line_start = line_starts[line];
      let line_end = line_starts
        .get(line + 1)
        .map_or(ANTD_MIN_JS.len(), |next_line_start| next_line_start - 1);
      for character in ANTD_MIN_JS[line_start + current_byte_column..line_end].chars() {
        if current_utf16_column == utf16_column {
          break;
        }
        current_utf16_column += character.len_utf16() as u32;
        current_byte_column += character.len_utf8();
      }
      assert_eq!(
        current_utf16_column, utf16_column,
        "source map column should be a UTF-16 character boundary"
      );
      positions.push(line_start + current_byte_column);
    }

    let source_map = SwcSourceMap::default();
    let file = source_map.new_source_file(
      Arc::new(FileName::Custom("antd.min.js".into())),
      ANTD_MIN_JS,
    );
    let positions = positions
      .into_iter()
      .map(|position| {
        file.start_pos + BytePos(u32::try_from(position).expect("fixture position should fit u32"))
      })
      .collect();

    Self { file, positions }
  }

  fn run(&self) -> u64 {
    benchmark_source_map_position_conversion(&self.file, &self.positions)
  }
}

pub fn benchmark_javascript_compiler_source_map(c: &mut Criterion) {
  let mut input_map = SourceMap::from_json(ANTD_MIN_JS_MAP.to_string())
    .expect("antd source map fixture should be valid");
  // The fixture has an empty sourceRoot. The direct path takes maps without one.
  assert!(input_map.source_root().unwrap_or_default().is_empty());
  input_map.set_source_root(None);
  let benchmark = SourceMapPositionBenchmark::new(&input_map);
  assert!(!benchmark.positions.is_empty());
  assert_ne!(benchmark.run(), 0);

  c.bench_function(
    "rust@javascript_compiler_source_map@antd_minified_positions",
    |b| b.iter(|| black_box(benchmark.run())),
  );
  benchmark_combined_source_map(c, &input_map);
}

fn benchmark_combined_source_map(c: &mut Criterion, input_map: &SourceMap) {
  // Prepare the outer positions with SWC once, outside the measured composition.
  let output = JavaScriptCompiler::new()
    .minify(
      FileName::Custom("antd.min.js".into()),
      ANTD_MIN_JS,
      JsMinifyOptions {
        minify: true,
        compress: BoolOrDataConfig::from_bool(false),
        mangle: BoolOrDataConfig::from_bool(false),
        source_map: BoolOrDataConfig::from_bool(true),
        ..Default::default()
      },
      None,
      None::<fn(&SingleThreadedComments)>,
    )
    .expect("SWC should print the antd fixture");
  let outer_map = output.map.expect("SWC should emit an outer source map");
  let outer_positions = outer_map
    .decoded_mappings()
    .filter_map(|mapping| {
      let original = mapping.original?;
      Some((
        mapping.generated_line,
        mapping.generated_column,
        original.original_line,
        original.original_column,
        original
          .name_index
          .and_then(|id| outer_map.get_name(id as usize)),
      ))
    })
    .collect::<Vec<_>>();

  let compose = || {
    benchmark_build_combined_source_map(
      input_map,
      ANTD_MIN_JS,
      &output.code,
      outer_positions.iter().copied(),
    )
  };
  let map = compose().expect("antd source maps should compose");
  assert!(
    map
      .decoded_mappings()
      .any(|mapping| mapping.original.is_some())
  );

  c.bench_function(
    "rust@javascript_compiler_source_map@antd_combined_source_map",
    |b| b.iter(|| black_box(compose())),
  );
}
