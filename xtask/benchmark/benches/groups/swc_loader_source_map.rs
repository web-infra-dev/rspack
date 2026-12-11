use std::{cell::OnceCell, sync::Arc};

use rspack::builder::{Builder, Devtool, ModuleRuleBuilder};
use rspack_benchmark::Criterion;
use rspack_core::{
  CacheOptions, Compiler, Mode, ModuleOptions, ModuleRuleEffect, ModuleRuleMatcher, ModuleRuleUse,
  ModuleRuleUseLoader, Optimization, RuleSetCondition,
};
use rspack_fs::{MemoryFileSystem, WritableFileSystem};
use rspack_regex::RspackRegex;
use rspack_sources::SourceMap;
use rspack_tasks::{CompilerContext, within_compiler_context, within_compiler_context_sync};
use serde_json::json;

use crate::groups::diagnostics::assert_no_compilation_errors;

const MODULE_COUNT: usize = 128;
const LINES_PER_MODULE: usize = 128;
const SOURCES_CONTENT_BYTES: usize = 99_000;

async fn fixture() -> Arc<MemoryFileSystem> {
  let fs = Arc::new(MemoryFileSystem::default());
  fs.create_dir_all("/src".into()).await.unwrap();

  let source: String = (0..LINES_PER_MODULE)
    .map(|value| format!("globalThis.sink = {value};\n"))
    .collect();
  let mut original: String = (0..LINES_PER_MODULE)
    .map(|value| format!("globalThis.sink = ({value} as number);\n"))
    .collect();
  // Pad the original file after its last mapped line.
  let padding_len = SOURCES_CONTENT_BYTES - original.len() - 4;
  original.push_str("/*");
  original.extend(std::iter::repeat_n('x', padding_len));
  original.push_str("*/");
  let mappings = format!("AAAA{}", ";AACA".repeat(LINES_PER_MODULE - 1));
  let mut entry = String::new();

  for index in 0..MODULE_COUNT {
    let name = format!("module-{index}");
    let code = format!("{source}//# sourceMappingURL={name}.js.map\n");
    let map = json!({
      "version": 3,
      "sources": [format!("{name}.ts")],
      "sourcesContent": [&original],
      "names": [],
      "mappings": &mappings,
    });
    fs.write(format!("/src/{name}.js").as_str().into(), code.as_bytes())
      .await
      .unwrap();
    fs.write(
      format!("/src/{name}.js.map").as_str().into(),
      map.to_string().as_bytes(),
    )
    .await
    .unwrap();
    entry.push_str(&format!("import './{name}.js';\n"));
  }

  fs.write("/src/index.js".into(), entry.as_bytes())
    .await
    .unwrap();
  fs
}

fn compiler(fs: Arc<MemoryFileSystem>) -> (Arc<CompilerContext>, Compiler) {
  let context = Arc::new(CompilerContext::new());
  let compiler = within_compiler_context_sync(context.clone(), || {
    Compiler::builder()
      .context("/src")
      .entry("main", "./index.js")
      .mode(Mode::Development)
      .devtool(Devtool::SourceMap)
      .cache(CacheOptions::Disabled)
      .optimization(Optimization::builder().minimize(false))
      .input_filesystem(fs)
      .output_filesystem(Arc::new(MemoryFileSystem::default()))
      .module(ModuleOptions::builder().rule(ModuleRuleBuilder {
        matcher: ModuleRuleMatcher {
          test: Some(RuleSetCondition::Regexp(
            RspackRegex::new(r"module-\d+\.js$").unwrap(),
          )),
          ..Default::default()
        },
        effect: ModuleRuleEffect {
          extract_source_map: Some(true),
          r#use: ModuleRuleUse::Array(vec![ModuleRuleUseLoader::new(
            "builtin:swc-loader".to_string(),
            None,
            None,
          )]),
          ..Default::default()
        },
        ..Default::default()
      }))
      .enable_loader_swc()
      .build()
      .unwrap()
  });

  (context, compiler)
}

pub fn benchmark_swc_loader_source_map(c: &mut Criterion) {
  let fixture_state = OnceCell::new();
  c.bench_function("rust@swc_loader@upstream_source_map", |b| {
    let (rt, fs) = fixture_state.get_or_init(|| {
      let rt = rspack_benchmark::build_compiler_tokio_rt();
      let fs = rt.block_on(fixture());

      let (context, mut check) = compiler(fs.clone());
      rt.block_on(within_compiler_context(context, async move {
        check.run().await.unwrap();
        assert_no_compilation_errors(&check.compilation, "SWC loader source map fixture");
        let source = check.compilation.assets()["main.js.map"]
          .get_source()
          .expect("source map asset should have content");
        let map = SourceMap::from_bytes(source.buffer().into_owned()).unwrap();
        assert_eq!(
          map
            .sources()
            .iter()
            .filter(|name| name.ends_with(".ts"))
            .count(),
          MODULE_COUNT
        );
      }));

      (rt, fs)
    });

    b.iter_batched(
      || compiler(fs.clone()),
      |(context, mut compiler)| {
        rt.block_on(within_compiler_context(context, async move {
          compiler.run().await.unwrap();
          assert_no_compilation_errors(&compiler.compilation, "SWC loader source map benchmark");
        }));
      },
      criterion::BatchSize::PerIteration,
    );
  });
}
