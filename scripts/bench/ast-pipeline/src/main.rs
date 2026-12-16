use std::hint::black_box;
#[cfg(feature = "count-allocations")]
use std::{
  alloc::{GlobalAlloc, Layout, System},
  sync::atomic::{AtomicIsize, Ordering::Relaxed},
};

use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{Lang, SourceType};
use swc_next_ecma_parser::{CommentMode, Options, Parser, TokenParserConfig};
use swc_next_ecma_semantic::{AnalyzeOptions, SyntaxChecks, analyze};
#[cfg(feature = "count-allocations")]
mod allocation {
  use super::*;
  static LIVE: AtomicIsize = AtomicIsize::new(0);
  struct Counting;
  unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
      let ptr = unsafe { System.alloc(l) };
      if !ptr.is_null() {
        LIVE.fetch_add(l.size() as isize, Relaxed);
      }
      ptr
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
      LIVE.fetch_sub(l.size() as isize, Relaxed);
      unsafe { System.dealloc(p, l) }
    }
  }
  #[global_allocator]
  static GLOBAL: Counting = Counting;
  pub fn live() -> isize {
    LIVE.load(Relaxed)
  }
}
#[cfg(feature = "count-allocations")]
use allocation::live;
#[cfg(not(feature = "count-allocations"))]
fn live() -> isize {
  0
}
use std::{fs, path::PathBuf, sync::Arc, time::Instant};

use swc_next_ecma_ast::AstCtx;
type SnapshotSource = Arc<str>;
#[path = "../../../../crates/rspack_plugin_javascript/src/ast_codegen/snapshot.rs"]
mod snapshot;
use snapshot::FrozenProgram;
use swc_next_ecma_codegen::{Options as Print, generate};
use swc_next_ecma_minifier::Minifier;
use swc_next_ecma_transformer::{Transformer, TransformerOptions, jsx::JsxOptions};

fn parser_options(ty: SourceType, lang: Lang) -> Options {
  Options {
    source_type: ty,
    lang,
    preserve_parens: false,
    comments: CommentMode::Flat,
    decode_jsx_html_entities: matches!(lang, Lang::Tsx | Lang::Jsx),
  }
}
fn analysis() -> AnalyzeOptions {
  let check_syntax = SyntaxChecks::all()
    - SyntaxChecks::REDECLARATIONS
    - SyntaxChecks::TS_IMPORT_ALIAS_CONFLICTS
    - SyntaxChecks::REGEXP_LITERALS
    - SyntaxChecks::PRIVATE_NAME_REFERENCES
    - SyntaxChecks::DUPLICATE_PRIVATE_NAMES
    - SyntaxChecks::DELETE_PRIVATE_FIELDS
    - SyntaxChecks::SUPER_CALLS
    - SyntaxChecks::FUNCTION_DECLARATIONS
    - SyntaxChecks::CLASS_MEMBER_NAMES
    - SyntaxChecks::STRICT_BINDING_NAMES
    - SyntaxChecks::STRICT_ASSIGNMENT_TARGETS
    - SyntaxChecks::DUPLICATE_EXPORTS
    - SyntaxChecks::UNRESOLVED_EXPORTS
    - SyntaxChecks::CONTINUE_STATEMENTS
    - SyntaxChecks::BREAK_STATEMENTS
    - SyntaxChecks::AWAIT_EXPRESSIONS
    - SyntaxChecks::YIELD_EXPRESSIONS;
  AnalyzeOptions { check_syntax }
}
fn print(tree: &AstCtx<'_>, minify: bool) -> String {
  generate(
    tree,
    Print {
      minify,
      comments: !minify,
      ..Default::default()
    },
  )
  .code
}

fn main() {
  fn shared<T: Send + Sync>() {}
  shared::<FrozenProgram>();
  let mut args = std::env::args().skip(1);
  let base = PathBuf::from(args.next().unwrap());
  let action = args.next().unwrap();
  let mode = action.as_str();
  let folder = match mode {
    "split" | "fused" | "transform-check" => "frontend",
    "minify" | "direct" | "restored" => "chunks",
    "parse" | "arena" | "full" | "symbols" | "freeze" | "check" | "reparse" => "modules",
    _ => panic!("invalid action"),
  };
  let mut paths: Vec<_> = fs::read_dir(base.join(folder))
    .unwrap()
    .map(|e| e.unwrap().path())
    .collect();
  paths.sort();
  assert!(!paths.is_empty());
  let inputs: Vec<_> = paths
    .iter()
    .map(|p| Arc::<str>::from(fs::read_to_string(p).unwrap()))
    .collect();
  let bytes: usize = inputs.iter().map(|s| s.len()).sum();
  // An optional byte cap for the sequential retention experiment. The source
  // corpus remains live for reparsing if a program does not fit.
  let budget: usize = args
    .next()
    .map(|n| n.parse().unwrap())
    .unwrap_or(usize::MAX);
  let mut retained_input = 0;
  let mut snapshot_bytes = 0;
  let mut parse = 0;
  let mut semantic = 0;
  let mut freeze = 0;
  let mut thaw = 0;
  let mut optimize = 0;
  let mut emit = 0;
  let mut outputs = Vec::new();
  let base_live = live();
  let mut arenas = Vec::new();
  if matches!(mode, "parse" | "arena" | "full") {
    arenas.resize_with(paths.len(), Allocator::new)
  }
  let mut trees = vec![];
  let mut semantics = vec![];
  let mut snapshots = vec![];
  let mut symbols = vec![];
  let start = Instant::now();
  for (i, (path, text)) in paths.iter().zip(&inputs).enumerate() {
    let ext = path.extension().unwrap().to_str().unwrap();
    let ty = match ext {
      "esm" => SourceType::Module,
      "dynamic" => SourceType::CommonJs,
      "auto" | "js" | "jsx" | "ts" | "tsx" => SourceType::Unambiguous,
      _ => panic!(),
    };
    let lang = match ext {
      "ts" => Lang::Ts,
      "tsx" => Lang::Tsx,
      "jsx" => Lang::Jsx,
      _ => Lang::Js,
    };
    let scratch = Allocator::new();
    if let Some(arena) = arenas.get(i) {
      let parsed = Parser::init(arena, text, parser_options(ty, lang), TokenParserConfig).parse();
      assert!(parsed.diagnostics.is_empty());
      if mode == "parse" {
        trees.push(parsed.ast);
      } else {
        let checked = analyze(parsed.ast, analysis());
        assert!(checked.diagnostics.is_empty());
        let (tree, sem) = checked.semantic.into_parts();
        trees.push(tree);
        if mode == "full" {
          semantics.push(sem)
        }
      }
      continue;
    }
    let arena = &scratch;
    let now = Instant::now();
    let parsed = Parser::init(arena, text, parser_options(ty, lang), TokenParserConfig).parse();
    parse += now.elapsed().as_nanos();
    assert!(
      parsed.diagnostics.is_empty(),
      "{path:?}: {:?}",
      parsed.diagnostics
    );
    drop(parsed.tokens);
    let mut ast = parsed.ast;
    if folder == "frontend" {
      let analyzed = analyze(&mut ast, Default::default());
      assert!(
        analyzed.diagnostics.is_empty(),
        "{path:?}: {:?}",
        analyzed.diagnostics
      );
      let dev = base.ends_with("development");
      let transformed = Transformer::transform(
        analyzed.semantic,
        TransformerOptions {
          filename: Some(path.file_name().unwrap().to_str().unwrap().into()),
          typescript: matches!(lang, Lang::Ts | Lang::Tsx).then(Default::default),
          jsx: (matches!(lang, Lang::Tsx | Lang::Jsx)).then(|| JsxOptions {
            development: dev,
            refresh: dev.then(Default::default),
            ..Default::default()
          }),
          ..Default::default()
        },
      );
      assert!(
        transformed.diagnostics.is_empty(),
        "{path:?}: {:?}",
        transformed.diagnostics
      );
      black_box(&transformed.semantic);
      if mode == "fused" {
        continue;
      }
      let now = Instant::now();
      let js = print(&ast, false);
      emit += now.elapsed().as_nanos();
      if mode == "transform-check" {
        let frozen = FrozenProgram::freeze(ast, text.clone()).unwrap();
        assert_eq!(print(&frozen.thaw_in(&Allocator::new()), false), js);
      }
      let a = Allocator::new();
      let now = Instant::now();
      let again = Parser::init(&a, &js, parser_options(ty, Lang::Js), TokenParserConfig).parse();
      parse += now.elapsed().as_nanos();
      assert!(
        again.diagnostics.is_empty(),
        "{path:?}: {:?}",
        again.diagnostics
      );
      let now = Instant::now();
      let checked = analyze(again.ast, analysis());
      assert!(checked.diagnostics.is_empty());
      black_box(checked.semantic);
      semantic += now.elapsed().as_nanos();
      continue;
    }
    let now = Instant::now();
    let checked = analyze(
      ast,
      if folder == "chunks" {
        Default::default()
      } else {
        analysis()
      },
    );
    semantic += now.elapsed().as_nanos();
    assert!(
      checked.diagnostics.is_empty(),
      "{path:?}: {:?}",
      checked.diagnostics
    );
    let (ast, sem) = checked.semantic.into_parts();
    if folder == "chunks" {
      let frozen;
      let allocator = Allocator::new();
      let mut program = if mode == "restored" {
        frozen = FrozenProgram::freeze(ast, text.clone()).unwrap();
        let now = Instant::now();
        let tree = frozen.thaw_in(&allocator);
        thaw += now.elapsed().as_nanos();
        tree
      } else {
        ast
      };
      let now = Instant::now();
      Minifier::minify(
        &mut program,
        swc_next_ecma_minifier::MinifierOptions {
          compress: Some(swc_next_ecma_minifier::CompressOptions {
            target: 5,
            ..Default::default()
          }),
          ..Default::default()
        },
      );
      optimize += now.elapsed().as_nanos();
      let now = Instant::now();
      let output = print(&program, true);
      emit += now.elapsed().as_nanos();
      outputs.push(output);
      continue;
    }
    match mode {
      "symbols" => symbols.push(
        sem
          .iter_references()
          .map(|r| (r.reference.node, r.reference.symbol, r.reference.flags))
          .collect::<Box<[_]>>(),
      ),
      "freeze" | "check" => {
        let expected = (mode == "check").then(|| print(&ast, false));
        let now = Instant::now();
        let frozen = FrozenProgram::freeze(ast, text.clone()).unwrap();
        freeze += now.elapsed().as_nanos();
        if frozen.retained_bytes() > budget - snapshot_bytes {
          assert_eq!(mode, "freeze", "verification requires the complete corpus");
          continue;
        }
        retained_input += text.len();

        debug_assert!(frozen.wire_bytes().len() <= frozen.retained_bytes());
        debug_assert_eq!(frozen.source_len(), text.len());
        snapshot_bytes += frozen.retained_bytes();
        snapshots.push((frozen, expected));
      }
      _ => {
        black_box((ast, sem));
      }
    }
  }
  let elapsed = start.elapsed().as_nanos();
  let extra = live() - base_live;
  black_box((&trees, &semantics, &symbols, &arenas));
  for (frozen, expected) in &snapshots {
    let a = Allocator::new();
    let now = Instant::now();
    let restored = frozen.thaw_in(&a);
    thaw += now.elapsed().as_nanos();
    black_box(&restored);
    if let Some(js) = expected {
      assert_eq!(&print(&restored, false), js);
    }
  }
  if !outputs.is_empty() {
    fs::create_dir_all(base.join(mode)).unwrap();
    for (path, output) in paths.iter().zip(outputs) {
      fs::write(base.join(mode).join(path.file_name().unwrap()), output).unwrap();
    }
  }
  let timed = match mode {
    "direct" => optimize + emit,
    "restored" => thaw + optimize + emit,
    _ => elapsed,
  };
  println!(
    r#"{{"mode":"{mode}","count":{},"bytes":{bytes},"counting":{},"live":{extra},"retained":{},"retainedInput":{retained_input},"frozen":{snapshot_bytes},"elapsed_ns":{timed},"parse_ns":{parse},"semantic_ns":{semantic},"freeze_ns":{freeze},"thaw_ns":{thaw},"optimize_ns":{optimize},"print_ns":{emit}}}"#,
    paths.len(),
    cfg!(feature = "count-allocations"),
    snapshots.len()
  );
}
