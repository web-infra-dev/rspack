//! Opt-in closed ESM entry experiment. Unsupported inputs fail before emission.
//! The regular parser, dependency scanner and concatenation planner stay in charge.
mod builder;
mod plan;
mod snapshot;
mod source;
use std::sync::{
  Arc, Mutex,
  atomic::{AtomicUsize, Ordering},
};

use rspack_core::{
  CacheOptions, Chunk, ChunkUkey, Compilation, ModuleIdentifier, NormalModule, RuntimeSpec,
  SourceType,
  rspack_sources::{BoxSource, SourceExt},
};
use rspack_error::{Result, error};
use snapshot::FrozenProgram;
pub use source::ChunkSource;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{AstCtx, Lang, SourceType as JsSourceType};
use swc_next_ecma_semantic::Semantic;

use crate::parser_and_generator::JavaScriptParserAndGenerator;

fn strict() -> bool {
  std::env::var("RSPACK_AST_CODEGEN").as_deref() == Ok("strict")
}

pub(crate) struct Budget {
  limit: usize,
  used: AtomicUsize,
}

impl Budget {
  pub(crate) fn from_env() -> Result<Option<Arc<Self>>> {
    if !strict() {
      return Ok(None);
    }
    let limit = match std::env::var("RSPACK_AST_BUDGET_BYTES") {
      Ok(value) => value
        .parse()
        .map_err(|_| error!("astCodegen strict: invalid byte budget"))?,
      Err(_) => 64 * 1024 * 1024,
    };
    Ok(Some(Arc::new(Self {
      limit,
      used: AtomicUsize::new(0),
    })))
  }

  fn reserve(self: &Arc<Self>, program: FrozenProgram) -> Result<Retained> {
    let bytes = program.retained_bytes() + program.source_len();
    self
      .used
      .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
        used.checked_add(bytes).filter(|total| *total <= self.limit)
      })
      .map_err(|_| {
        error!(
          "astCodegen strict: snapshot budget {} bytes exceeded ({} requested)",
          self.limit, bytes
        )
      })?;
    Ok(Retained {
      program,
      budget: self.clone(),
      bytes,
    })
  }
}

// The counter covers snapshot payloads and their owned source, not temporary
// arenas, binding summaries, container overhead or the emitted asset.
struct Retained {
  program: FrozenProgram,
  budget: Arc<Budget>,
  bytes: usize,
}

impl Drop for Retained {
  fn drop(&mut self) {
    self.budget.used.fetch_sub(self.bytes, Ordering::Relaxed);
  }
}

// The decoder may only borrow the exact bytes used to create the snapshot.
// Keep an immutable native source alive, never a plugin callback. The isolated
// replay tool uses Arc<str> as its equivalent source owner.
#[derive(PartialEq, Eq)]
enum SnapshotSource {
  Native(BoxSource),
  Owned(Arc<str>),
}
impl SnapshotSource {
  fn new(source: &BoxSource, text: &str) -> Self {
    use rspack_core::rspack_sources::{RawBufferSource, RawStringSource};
    let raw = source.as_ref().as_any();
    if (raw.is::<RawStringSource>() || raw.is::<RawBufferSource>())
      && matches!(
        source.source().into_string_lossy(),
        std::borrow::Cow::Borrowed(_)
      )
    {
      Self::Native(source.clone())
    } else {
      Self::Owned(text.into())
    }
  }
}
impl std::ops::Deref for SnapshotSource {
  type Target = str;
  fn deref(&self) -> &str {
    match self {
      Self::Owned(s) => s,
      Self::Native(s) => match s.source().into_string_lossy() {
        std::borrow::Cow::Borrowed(text) => text,
        _ => unreachable!("immutable raw source changed representation"),
      },
    }
  }
}

struct Input {
  nodes: usize,
  extra: usize,
  snapshot: Retained,
  symbols: plan::Symbols,
}

#[derive(Default)]
pub(crate) struct ModuleSlot {
  budget: Option<Arc<Budget>>,
  // Only a single consumer is admitted. The slot is emptied on transfer to
  // the linker, or dropped with its module on cancellation.
  input: Mutex<Option<Input>>,
}

impl ModuleSlot {
  pub(crate) fn new(budget: Option<Arc<Budget>>) -> Self {
    Self {
      budget,
      ..Default::default()
    }
  }
  pub(crate) fn enabled(&self) -> bool {
    self.budget.is_some()
  }
  pub(crate) fn reset(&mut self) {
    self.input = Mutex::default()
  }
  pub(crate) fn capture(
    &mut self,
    tree: AstCtx<'_>,
    semantic: &Semantic<'_>,
    id: ModuleIdentifier,
    raw: &BoxSource,
  ) -> Result<()> {
    let Some(budget) = &self.budget else {
      return Ok(());
    };
    let source = SnapshotSource::new(raw, tree.source());
    let _trace = tracing::info_span!(target:"rspack_ast","module.freeze",bytes=source.len());
    let _guard = _trace.enter();
    // SAFETY: only read handles from this parser's semantic model and AST.
    let symbols = plan::Symbols::collect(unsafe { tree.ast() }, semantic)?;
    let nodes = tree.node_count();
    let extra = tree.extra_data_count();
    let snapshot = budget.reserve(
      FrozenProgram::freeze(tree, source)
        .ok_or_else(|| error!("astCodegen strict: invalid source for {id}"))?,
    )?;
    self.input = Mutex::new(Some(Input {
      snapshot,
      symbols,
      nodes,
      extra,
    }));
    Ok(())
  }
}

pub(crate) fn link(
  compilation: &Compilation,
  group: ModuleIdentifier,
  ordered: &[ModuleIdentifier],
  runtime: Option<&RuntimeSpec>,
) -> Result<BoxSource> {
  let _trace = tracing::info_span!(target:"rspack_ast","ast.link",modules=ordered.len());
  let _guard = _trace.enter();
  let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
  let options = &compilation.options;
  if !matches!(options.cache, CacheOptions::Disabled)
    || !options.incremental.passes.is_empty()
    || compilation.hot
    || options.devtool.is_some()
    || !options.output.iife
    || options.output.module
    || options.output.library.is_some()
  {
    return Err(error!(
      "astCodegen strict: requires cache, incremental, HMR, devtool and library disabled and classic IIFE output"
    ));
  }
  if cg.get_number_of_module_chunks(group) != 1 || !cg.is_entry_module(&group) {
    return Err(error!(
      "astCodegen strict: {group} must be a closed static ESM entry, with concatenation enabled"
    ));
  }
  let graph = compilation.get_module_graph();
  let mut inputs = Vec::with_capacity(ordered.len());
  for id in ordered {
    let module = graph
      .module_by_identifier(id)
      .and_then(|m| m.downcast_ref::<NormalModule>())
      .ok_or_else(|| error!("astCodegen strict: expected JavaScript module {id}"))?;
    let generator = module
      .parser_and_generator()
      .downcast_ref::<JavaScriptParserAndGenerator>()
      .ok_or_else(|| error!("astCodegen strict: unexpected generator for {id}"))?;
    let input = generator
      .retained
      .input
      .lock()
      .map_err(|_| error!("astCodegen strict: poisoned snapshot slot"))?
      .take()
      .ok_or_else(|| error!("astCodegen strict: missing or shared snapshot for {id}"))?;
    inputs.push((*id, module, input));
  }
  let budget = inputs
    .first()
    .ok_or_else(|| error!("astCodegen strict: empty entry"))?
    .2
    .snapshot
    .budget
    .clone();
  let plans = plan::resolve(compilation, &inputs)?;
  let allocator = Allocator::new();
  let mut tree = AstCtx::new("", &allocator);
  // SAFETY: Builders only put freshly allocated target handles into the
  // destination. Source handles are used solely to read their own input.
  let target = unsafe { tree.ast_mut() };
  target.set_source_metadata(JsSourceType::Script, Lang::Js);
  // The source tables already account for most of the target nodes. Reserve
  // once so arena growth does not retain a series of superseded buffers.
  let nodes = inputs.iter().map(|(_, _, i)| i.nodes).sum::<usize>();
  let extra = inputs.iter().map(|(_, _, i)| i.extra).sum::<usize>();
  target.reserve(nodes + 8, extra + 8);
  let mut body = Vec::with_capacity(inputs.len());
  for ((id, module, input), names) in inputs.into_iter().zip(plans) {
    let arena = Allocator::new();
    let thawed = tracing::info_span!(target:"rspack_ast","module.thaw",bytes=input.snapshot.bytes)
      .in_scope(|| input.snapshot.program.thaw_in(&arena));
    // SAFETY: no handles escape this input's import pass.
    let src = unsafe { thawed.ast() };
    let edits = plan::edits(compilation, module, runtime, src)?;
    builder::append(src, target, &names, edits, &mut body)
      .map_err(|e| error!("astCodegen strict: {id}: {e}"))?;
  }
  builder::wrap(target, body);
  // With no downstream AST consumer the IIFE is already the final asset.
  // Avoid serializing and restoring the entire chunk just to print it.
  if crate::JsPlugin::get_compilation_hooks(compilation.id())
    .try_read()
    .is_ok_and(|hooks| !hooks.ast_minimizer)
  {
    return Ok(ChunkSource::finish(&tree).boxed());
  }
  let _trace = tracing::info_span!(target: "rspack_ast", "ast.freeze");
  let _guard = _trace.enter();
  let linked = budget.reserve(
    FrozenProgram::freeze(tree, SnapshotSource::Owned(Arc::from("")))
      .ok_or_else(|| error!("astCodegen strict: invalid chunk source"))?,
  )?;
  Ok(ChunkSource::new(linked).boxed())
}

pub(crate) fn render(
  compilation: &Compilation,
  key: &ChunkUkey,
  chunk: &Chunk,
) -> Result<BoxSource> {
  let graph = &compilation.build_chunk_graph_artifact;
  let cg = &graph.chunk_graph;
  let entries = cg.get_chunk_entry_modules(key);
  if entries.len() != 1
    || cg.get_number_of_chunk_modules(key) != 1
    || cg.has_chunk_runtime_modules(key)
    || chunk
      .get_entry_options(&graph.chunk_group_by_ukey)
      .is_some_and(|e| e.library.is_some())
  {
    return Err(error!(
      "astCodegen strict: expected a single entry group without runtime modules or library"
    ));
  }
  let result = compilation
    .code_generation_results
    .get(&entries[0], Some(chunk.runtime()));
  let source = result
    .get(&SourceType::JavaScript)
    .filter(|s| ChunkSource::get(s).is_some())
    .ok_or_else(|| {
      error!(
        "astCodegen strict: text code generation detected for {}",
        entries[0]
      )
    })?;
  Ok(source.clone())
}
