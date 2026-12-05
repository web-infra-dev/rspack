use std::{
  cell::{OnceCell, RefCell},
  hint::black_box,
};

use criterion::{BatchSize, Criterion, criterion_group};
use rspack::builder::{Builder as _, Devtool};
use rspack_core::{CacheOptions, Compilation, Compiler, Mode, ProcessAssetsPass, pass::PassExt};
use rspack_sources::{
  BoxSource, CachedSource, ConcatSource, MapOptions, OriginalSource, RawStringSource,
  ReplaceSource, Source, SourceExt, SourceMapSource, WithoutOriginalOptions,
};
use rspack_tasks::within_compiler_context_for_testing_sync;
use serde_json::Value;

const MODULE_CODE: &str = "const { label, value } = props;\n\
  const title = label.trim().toUpperCase();\n\
  const count = Number(value) || 0;\n\
  exports.render = () => ({ title, count, active: count > 0 });\n\
  exports.update = (next) => ({ ...next, title });\n";

fn make_chunk(first_module: usize, sections: usize) -> BoxSource {
  let mut source = ConcatSource::default();
  let render = MODULE_CODE.find("render").expect("module export") as u32;
  for module_index in first_module..first_module + sections {
    let name = format!("/src/components/{module_index}.js");
    let map = OriginalSource::new(MODULE_CODE, name.as_str())
      .map(&MapOptions::new(true))
      .expect("benchmark module should have mappings");
    let module = SourceMapSource::new(WithoutOriginalOptions {
      value: MODULE_CODE,
      name,
      source_map: map,
    });

    // Chunk rendering adds generated-only factory boundaries around module code.
    source.add(RawStringSource::from_static(
      "function module(exports, props) {\n",
    ));
    if module_index.is_multiple_of(5) {
      let mut edited = ReplaceSource::new(module);
      edited.replace_static(render, render + 6, "renderComponent", None);
      source.add(edited);
    } else {
      source.add(module);
    }
    source.add(RawStringSource::from_static("}\n"));
  }
  // Share the chunk graph across iterations. Each iteration gets a fresh CachedSource.
  let _ = source.children();
  source.boxed()
}

fn reset_assets(compilation: &mut Compilation, chunks: &[(String, BoxSource, usize)]) {
  *compilation.assets_mut() = chunks
    .iter()
    .map(|(name, source, _)| {
      (
        name.clone(),
        CachedSource::new(source.clone()).boxed().into(),
      )
    })
    .collect();
  compilation.get_logging().clear();
}

fn bench(c: &mut Criterion) {
  within_compiler_context_for_testing_sync(|| {
    let rt = rspack_benchmark::build_tokio_rt();
    let _guard = rt.enter();
    let mut group = c.benchmark_group("devtool_index_source_map");

    const SECTIONS: usize = 8192;
    // Hold the number of mapped sections constant across the three throughput cases.
    // The skewed case fits in the asset sample and its outlier exceeds half of the total work.
    for (name, small_chunks, sections_per_chunk, large_sections) in [
      ("small_chunk", 1, 64, 0),
      ("large_chunk", 0, 0, SECTIONS),
      ("balanced_chunks", 256, SECTIONS / 256, 0),
      ("skewed_chunks", 31, 24, SECTIONS - 31 * 24),
    ] {
      let fixture = OnceCell::new();
      group.bench_function(name, |b| {
        let (chunks, compilation) = fixture.get_or_init(|| {
          let mut chunks: Vec<_> = (0..small_chunks)
            .map(|index| {
              (
                format!("chunk-{index}.js"),
                make_chunk(index * sections_per_chunk, sections_per_chunk),
                sections_per_chunk,
              )
            })
            .collect();
          if large_sections > 0 {
            chunks.push((
              "large.js".into(),
              make_chunk(small_chunks * sections_per_chunk, large_sections),
              large_sections,
            ));
          }

          let compiler = Compiler::builder()
            .context("/")
            .mode(Mode::Development)
            .devtool(Devtool::IndexSourceMap)
            .cache(CacheOptions::Disabled)
            .build()
            .expect("should build index source map benchmark compiler");
          let mut compilation = compiler.compilation;
          reset_assets(&mut compilation, &chunks);
          rt.block_on(ProcessAssetsPass.run_pass(&mut compilation))
            .expect("should generate the benchmark source maps");

          let assets = compilation.assets();
          for (name, _, sections) in &chunks {
            let map_filename = assets[name]
              .info
              .related
              .source_map
              .as_ref()
              .expect("the chunk should reference an external map");
            let map = assets[map_filename]
              .get_source()
              .expect("the map should have content");
            let json: Value = serde_json::from_slice(&map.buffer()).expect("valid source map JSON");
            assert_eq!(
              json["sections"].as_array().map(Vec::len),
              Some(*sections),
              "{name} should have one map section per mapped module"
            );
          }
          (chunks, RefCell::new(compilation))
        });

        b.iter_batched_ref(
          || reset_assets(&mut compilation.borrow_mut(), chunks),
          |_| {
            let mut compilation = compilation.borrow_mut();
            rt.block_on(ProcessAssetsPass.run_pass(&mut compilation))
              .expect("should generate the benchmark source maps");
            black_box(compilation.assets().len());
          },
          BatchSize::PerIteration,
        );
      });
    }
    group.finish();
  });
}

criterion_group!(stage, bench);
