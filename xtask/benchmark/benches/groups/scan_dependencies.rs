#![allow(clippy::unwrap_used)]

use std::{fs, process::Command};

use criterion::{BatchSize, black_box};
use rspack::builder::{Builder as _, NodeOptionBuilder};
use rspack_benchmark::Criterion;
use rspack_core::{
  BuildInfo, BuildMeta, Compiler, CompilerOptions, Mode, ModuleIdentifier, ModuleType,
  Optimization, ParseMeta, ParserOptions, ResourceData, RuntimeTemplate, SideEffectOption,
};
use rspack_paths::{AssertUtf8, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_plugin_javascript::{
  BoxJavascriptParserPlugin,
  parser_and_generator::{AstScanner, ParserRuntimeRequirementsData},
  visitors::{ScanDependenciesResult, scan_dependencies as run_scan_dependencies},
};
use rspack_tasks::within_compiler_context_for_testing_sync;
use rustc_hash::FxHashSet;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{Ast, Lang, SourceType as SwcSourceType};
use swc_next_ecma_parser::{CommentMode, Options, Parser, TokenParserConfig};
use swc_next_ecma_semantic::{AnalyzeOptions, Semantic, SyntaxChecks, analyze};

const THREE_MODULE_BENCHMARK_ID: &str = "rust@scan_dependencies@three_module";
const THREE_MODULE_RESOURCE_PATH: &str = "/node_modules/three/build/three.module.js";
const THREE_MODULE_TARBALL_URL: &str = "https://registry.npmjs.org/three/-/three-0.183.2.tgz";
const THREE_MODULE_TAR_ENTRY: &str = "package/build/three.module.js";

struct ScanDependenciesBenchmarkCaseSpec {
  benchmark_id: &'static str,
  source_text: String,
  resource_path: &'static str,
  module_type: ModuleType,
}

struct PreparedScanDependenciesBenchmarkCase<'a> {
  benchmark_id: &'static str,
  source_text: &'static str,
  resource_path: &'static str,
  compiler_options: &'a CompilerOptions,
  parser_options: &'a ParserOptions,
  module_identifier: ModuleIdentifier,
  module_type: ModuleType,
  resource_data: ResourceData,
  parser_runtime_requirements: ParserRuntimeRequirementsData,
}

struct PreparedScanDependenciesProgram {
  ast: Option<Ast<'static>>,
  semantic: Option<Semantic<'static>>,
  semicolons: FxHashSet<u32>,
  allocator: *mut Allocator,
}

impl Drop for PreparedScanDependenciesProgram {
  fn drop(&mut self) {
    // Drop AST and semantic before freeing the arena they borrow from.
    self.ast.take();
    self.semantic.take();
    // SAFETY: `allocator` was created with `Box::into_raw` and is no longer borrowed.
    unsafe {
      drop(Box::from_raw(self.allocator));
    }
  }
}

struct ScanDependenciesIterationState {
  program: PreparedScanDependenciesProgram,
  build_meta: BuildMeta,
  build_info: BuildInfo,
  semicolons: FxHashSet<u32>,
  parser_plugins: Vec<BoxJavascriptParserPlugin>,
  parse_meta: ParseMeta,
}

pub fn benchmark_scan_dependencies(c: &mut Criterion) {
  within_compiler_context_for_testing_sync(|| {
    register_scan_dependencies_benchmarks(c);
  })
}

fn register_scan_dependencies_benchmarks(c: &mut Criterion) {
  let compiler = create_scan_dependencies_compiler();
  let benchmark_cases = load_scan_dependencies_benchmark_specs()
    .into_iter()
    .map(|case_spec| prepare_scan_dependencies_benchmark_case(&compiler, case_spec))
    .collect::<Vec<_>>();

  for benchmark_case in &benchmark_cases {
    benchmark_case.assert_can_execute();
    register_scan_dependencies_benchmark_case(c, benchmark_case);
  }
}

fn register_scan_dependencies_benchmark_case(
  c: &mut Criterion,
  benchmark_case: &PreparedScanDependenciesBenchmarkCase<'_>,
) {
  c.bench_function(benchmark_case.benchmark_id, |b| {
    b.iter_batched(
      || benchmark_case.build_iteration_state(),
      |mut iteration_state| {
        let result = benchmark_case.execute_scan_dependencies(&mut iteration_state);
        black_box(result);
      },
      BatchSize::PerIteration,
    );
  });
}

fn create_scan_dependencies_compiler() -> Compiler {
  let mut optimization = Optimization::builder();
  optimization.inner_graph(true);
  optimization.side_effects(SideEffectOption::True);

  Compiler::builder()
    .context("/")
    .entry("main", "/src/index.js")
    .mode(Mode::Production)
    .optimization(optimization)
    .node(NodeOptionBuilder::default())
    .amd("amd".to_string())
    .build()
    .expect("scan_dependencies benchmark compiler should build")
}

fn load_scan_dependencies_benchmark_specs() -> Vec<ScanDependenciesBenchmarkCaseSpec> {
  vec![ScanDependenciesBenchmarkCaseSpec {
    benchmark_id: THREE_MODULE_BENCHMARK_ID,
    source_text: load_three_module_benchmark_source(),
    resource_path: THREE_MODULE_RESOURCE_PATH,
    module_type: ModuleType::JsEsm,
  }]
}

fn prepare_scan_dependencies_benchmark_case(
  compiler: &Compiler,
  case_spec: ScanDependenciesBenchmarkCaseSpec,
) -> PreparedScanDependenciesBenchmarkCase<'_> {
  let ScanDependenciesBenchmarkCaseSpec {
    benchmark_id,
    source_text,
    resource_path,
    module_type,
  } = case_spec;
  let source_text: &'static str = Box::leak(source_text.into_boxed_str());
  let parser_options = compiler
    .options
    .module
    .parser
    .as_ref()
    .and_then(|parser_map| parser_map.get("javascript"))
    .expect("scan_dependencies benchmark compiler should include javascript parser options");

  let runtime_template =
    RuntimeTemplate::new(compiler.options.clone()).create_module_code_template();

  PreparedScanDependenciesBenchmarkCase {
    benchmark_id,
    source_text,
    resource_path,
    compiler_options: &compiler.options,
    parser_options,
    module_identifier: resource_path.into(),
    module_type,
    resource_data: ResourceData::parse(resource_path.to_owned()),
    parser_runtime_requirements: ParserRuntimeRequirementsData::new(&runtime_template),
  }
}

fn parse_benchmark_program(
  resource_path: &str,
  source_text: &'static str,
  module_type: &ModuleType,
) -> PreparedScanDependenciesProgram {
  let allocator_ptr = Box::into_raw(Box::new(Allocator::default()));
  // SAFETY: `allocator_ptr` stays alive until `PreparedScanDependenciesProgram::drop`
  // after `ast` and `semantic` have been dropped.
  let allocator: &'static Allocator = unsafe { &*allocator_ptr };
  let parse_return = Parser::init(
    allocator,
    source_text,
    Options {
      source_type: match module_type {
        ModuleType::JsEsm => SwcSourceType::Module,
        ModuleType::JsDynamic => SwcSourceType::CommonJs,
        _ => SwcSourceType::Unambiguous,
      },
      lang: if resource_path.ends_with(".jsx") {
        Lang::Jsx
      } else {
        Lang::Js
      },
      preserve_parens: false,
      comments: CommentMode::Flat,
      decode_jsx_html_entities: false,
    },
    TokenParserConfig,
  )
  .parse();
  assert!(
    parse_return.diagnostics.is_empty(),
    "scan_dependencies benchmark source should parse without diagnostics: {:#?}",
    parse_return.diagnostics
  );
  let tokens = parse_return.tokens;
  let semantic_return = analyze(
    parse_return.ast,
    AnalyzeOptions {
      check_syntax: SyntaxChecks::all(),
    },
  );
  assert!(
    semantic_return.diagnostics.is_empty(),
    "scan_dependencies benchmark source should pass semantic analysis: {:#?}",
    semantic_return.diagnostics
  );
  let (ast, semantic) = semantic_return.semantic.into_parts();
  // SAFETY: Benchmark iterations own this AST and keep all handles within it.
  let ast = unsafe { ast.into_ast() };

  let mut semicolons = FxHashSet::default();
  let scan_diagnostics = AstScanner::new(&mut semicolons, &tokens).scan(&ast);
  assert!(
    scan_diagnostics.is_empty(),
    "scan_dependencies benchmark source should pass AST scanning: {scan_diagnostics:#?}"
  );

  PreparedScanDependenciesProgram {
    ast: Some(ast),
    semantic: Some(semantic),
    semicolons,
    allocator: allocator_ptr,
  }
}

impl PreparedScanDependenciesBenchmarkCase<'_> {
  fn build_iteration_state(&self) -> ScanDependenciesIterationState {
    let program = parse_benchmark_program(self.resource_path, self.source_text, &self.module_type);
    let semicolons = program.semicolons.clone();
    ScanDependenciesIterationState {
      program,
      semicolons,
      build_meta: BuildMeta::default(),
      build_info: BuildInfo::default(),
      parser_plugins: Vec::new(),
      parse_meta: ParseMeta::default(),
    }
  }

  fn execute_scan_dependencies(
    &self,
    iteration_state: &mut ScanDependenciesIterationState,
  ) -> ScanDependenciesResult {
    let ast = iteration_state
      .program
      .ast
      .take()
      .expect("iteration state should contain parsed AST");
    let semantic = iteration_state
      .program
      .semantic
      .as_ref()
      .expect("iteration state should contain semantic model");
    run_scan_dependencies(
      self.source_text,
      ast,
      semantic,
      &self.resource_data,
      self.compiler_options,
      &Default::default(),
      &self.module_type,
      None,
      None,
      &mut iteration_state.build_meta,
      &mut iteration_state.build_info,
      self.module_identifier,
      Some(self.parser_options),
      &mut iteration_state.semicolons,
      &mut iteration_state.parser_plugins,
      std::mem::take(&mut iteration_state.parse_meta),
      &self.parser_runtime_requirements,
    )
    .unwrap_or_else(|diagnostics| {
      panic!(
        "{} should execute without scan errors. Diagnostics: {diagnostics:#?}",
        self.benchmark_id
      )
    })
  }

  fn assert_can_execute(&self) {
    let mut iteration_state = self.build_iteration_state();
    let _ = self.execute_scan_dependencies(&mut iteration_state);
  }
}

fn load_three_module_benchmark_source() -> String {
  let cache_path = three_module_source_cache_path();
  if !cache_path.exists() {
    cache_three_module_benchmark_source(&cache_path);
  }

  fs::read_to_string(&cache_path).unwrap_or_else(|err| {
    panic!("failed to read cached three.module.js benchmark source from {cache_path}: {err}")
  })
}

fn cache_three_module_benchmark_source(cache_path: &Path) {
  ensure_parent_directory_exists(cache_path);

  let tarball_path = cache_path.with_extension("tgz");
  let temporary_source_path = cache_path.with_extension("tmp");

  download_file(THREE_MODULE_TARBALL_URL, &tarball_path);
  extract_tarball_entry_to_file(
    &tarball_path,
    THREE_MODULE_TAR_ENTRY,
    &temporary_source_path,
  );
  fs::rename(&temporary_source_path, cache_path).unwrap_or_else(|err| {
    panic!("failed to move extracted three.module.js benchmark source into {cache_path}: {err}")
  });
  let _ = fs::remove_file(&tarball_path);
}

fn ensure_parent_directory_exists(path: &Path) {
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent)
      .unwrap_or_else(|err| panic!("failed to create benchmark cache directory {parent}: {err}"));
  }
}

fn three_module_source_cache_path() -> PathBuf {
  benchmark_target_dir()
    .join("rspack_benchmark")
    .join("scan_dependencies")
    .join("three_module.js")
}

fn benchmark_target_dir() -> PathBuf {
  std::env::var_os("CARGO_TARGET_DIR").map_or_else(
    || workspace_root().join("target"),
    |dir| PathBuf::from(dir.assert_utf8()),
  )
}

fn workspace_root() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .ancestors()
    .nth(2)
    .expect("xtask/benchmark should live under the workspace root")
    .to_path_buf()
}

fn download_file(url: &str, destination: &Path) {
  let output = Command::new("curl")
    .args(["-fsSL", "-o"])
    .arg(destination)
    .arg(url)
    .output()
    .unwrap_or_else(|err| panic!("failed to spawn curl while downloading {url}: {err}"));

  if !output.status.success() {
    panic!(
      "failed to download {url} into {destination}: {}",
      String::from_utf8_lossy(&output.stderr)
    );
  }
}

fn extract_tarball_entry_to_file(archive_path: &Path, tar_entry: &str, destination: &Path) {
  let output = Command::new("tar")
    .args(["-xzOf"])
    .arg(archive_path)
    .arg(tar_entry)
    .output()
    .unwrap_or_else(|err| {
      panic!("failed to spawn tar while extracting {tar_entry} from {archive_path}: {err}")
    });

  if !output.status.success() {
    panic!(
      "failed to extract {tar_entry} from {archive_path}: {}",
      String::from_utf8_lossy(&output.stderr)
    );
  }

  fs::write(destination, output.stdout).unwrap_or_else(|err| {
    panic!("failed to write extracted benchmark source to {destination}: {err}")
  });
}
