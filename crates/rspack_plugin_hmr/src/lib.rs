mod chunk_versions;
mod hot_module_replacement;

use std::{
  collections::hash_map,
  future::Future,
  pin::Pin,
  sync::{Arc, LazyLock, Mutex},
};

use atomic_refcell::AtomicRefCell;
use chunk_versions::HotModuleReplacementChunkVersionsRuntimeModule;
use hot_module_replacement::HotModuleReplacementRuntimeModule;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AssetInfo, Chunk, ChunkGraph, ChunkKind, ChunkUkey, Compilation,
  CompilationAdditionalChunkRuntimeRequirements, CompilationAdditionalTreeRuntimeRequirements,
  CompilationAsset, CompilationContentHash, CompilationParams, CompilationProcessAssets,
  CompilationRecords, CompilerCompilation, DependencyType, LoaderContext, ModuleId,
  ModuleIdentifier, ModuleType, NormalModuleFactoryParser, NormalModuleLoader, ParserAndGenerator,
  ParserOptions, PathData, Plugin, RunnerContext, RuntimeGlobals, RuntimeModule, RuntimeModuleExt,
  RuntimeSpec, SourceType,
  chunk_graph_chunk::{ChunkId, ChunkIdMap, ChunkIdSet},
  chunk_graph_module::{ModuleIdMap, ModuleIdSet},
  incremental::{IncrementalPasses, Mutation},
  rspack_sources::{RawStringSource, SourceExt},
};
use rspack_error::{Diagnostic, Result};
use rspack_hash::{RspackHashDigest, RspackHasher};
use rspack_hook::{plugin, plugin_hook};
use rspack_plugin_css::parser_and_generator::CssParserAndGenerator;
use rspack_plugin_javascript::{
  hot_module_replacement_plugin::{
    ImportMetaHotReplacementParserPlugin, ModuleHotReplacementParserPlugin,
  },
  parser_and_generator::JavaScriptParserAndGenerator,
};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

/// Safety with [atomic_refcell::AtomicRefCell]:
///
/// `previous_css_hashes` is only touched from the processAssets hook, which
/// runs serially (each compiler owns its plugin instance and drives one
/// compilation at a time). The content_hash tap runs concurrently across
/// chunks, so `collected_css_hashes` uses a `Mutex` instead.
#[plugin]
#[derive(Debug)]
pub struct HotModuleReplacementPlugin {
  // per-chunk css digests captured by the content_hash tap: the unsalted
  // css-related entries the css plugins feed into the chunk content hash,
  // i.e. derived from exactly the ordered module lists the css assets are
  // rendered from; chunks-hashes is incremental, so entries only arrive for
  // the chunks that were re-hashed this build
  collected_css_hashes: Mutex<ChunkIdMap<ChunkCssHashes>>,
  // the previous sealed build's per-chunk css digests: the old side of the
  // diff, advanced on every build like `CompilationRecords`
  previous_css_hashes: AtomicRefCell<ChunkIdMap<ChunkCssHashes>>,
  // per-chunk sibling chunks across the chunk's groups, keyed by build hash: a
  // build that is not recorded must not become the baseline, because the next
  // update is still diffed against `CompilationRecords`
  chunk_siblings: AtomicRefCell<Vec<(RspackHashDigest, Arc<ChunkIdMap<ChunkIdSet>>)>>,
}

impl Default for HotModuleReplacementPlugin {
  fn default() -> Self {
    Self::new_inner(Default::default(), Default::default(), Default::default())
  }
}

/// Digests of a chunk's CSS content, split per consumer: `css` for the native
/// css runtime, `mini_css` for CssExtractRspackPlugin, kept apart because
/// each feeds its own HMR runtime. `None` means the chunk has no css of that
/// kind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ChunkCssHashes {
  css: Option<RspackHashDigest>,
  mini_css: Option<RspackHashDigest>,
}

impl ChunkCssHashes {
  fn is_empty(&self) -> bool {
    self.css.is_none() && self.mini_css.is_none()
  }
}

fn is_module_unchanged(compilation: &Compilation, chunk: &Chunk, module: ModuleIdentifier) -> bool {
  let Some(records) = &compilation.records else {
    return false;
  };
  let Some(module_id) = ChunkGraph::get_module_id(&compilation.module_ids_artifact, module) else {
    return false;
  };
  let Some(old_hashes) = records.modules.get(module_id) else {
    return false;
  };
  let new_hash = compilation
    .code_generation_results
    .get_hash(&module, Some(chunk.runtime()));
  // Prefer the same runtime and chunk: other runtime variants may have different factories.
  if let Some(old_hash) = old_hashes.get(chunk.expect_id()).filter(|_| {
    records
      .chunks
      .get(chunk.expect_id())
      .is_some_and(|(runtime, _)| runtime == chunk.runtime())
  }) {
    return Some(old_hash) == new_hash;
  }
  let mut previous = old_hashes
    .iter()
    .filter(|(id, _)| {
      records.chunks.get(*id).is_some_and(|(runtimes, _)| {
        runtimes.iter(&compilation.runtime_names).any(|runtime| {
          records
            .runtimes
            .contains(&compilation.runtime_names, runtime.as_str())
            && chunk
              .runtime()
              .contains(&compilation.runtime_names, runtime.as_str())
        })
      })
    })
    .peekable();
  previous.peek().is_some() && previous.all(|(_, hash)| Some(hash) == new_hash)
}

fn chunk_siblings(compilation: &Compilation) -> ChunkIdMap<ChunkIdSet> {
  let graph = &compilation.build_chunk_graph_artifact;
  let mut result =
    ChunkIdMap::with_capacity_and_hasher(graph.chunk_by_ukey.len(), Default::default());
  for chunk in graph.chunk_by_ukey.values() {
    if chunk.kind() == ChunkKind::HotUpdate {
      continue;
    }
    let mut siblings = ChunkIdSet::default();
    for group in chunk.groups() {
      for key in &graph.chunk_group_by_ukey.expect_get(group).chunks {
        if *key != chunk.ukey() {
          siblings.insert(graph.chunk_by_ukey.expect_get(key).expect_id().clone());
        }
      }
    }
    result.insert(chunk.expect_id().clone(), siblings);
  }
  result
}

#[plugin_hook(CompilerCompilation for HotModuleReplacementPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  params: &mut CompilationParams,
) -> Result<()> {
  // HMR needs a unique hash when a previous module state is restored.
  if compilation.is_rebuild {
    compilation.hot_index += 1;
  }

  compilation.hot = true;
  compilation.set_dependency_factory(
    DependencyType::ImportMetaHotAccept,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_factory(
    DependencyType::ImportMetaHotDecline,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_factory(
    DependencyType::ModuleHotAccept,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_factory(
    DependencyType::ModuleHotDecline,
    params.normal_module_factory.clone(),
  );
  Ok(())
}

// Runs after the css plugins' taps (their default stage is 0) filled the
// css-related entries, and before the chunk-hash salt is applied to them, so
// the digests change exactly when the chunk's css content does.
#[plugin_hook(CompilationContentHash for HotModuleReplacementPlugin, stage = 100)]
fn content_hash(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  hashes: &mut HashMap<SourceType, RspackHasher>,
) -> Result<()> {
  // The content-hash key CssExtractRspackPlugin emits under.
  static MINI_EXTRACT_CSS: LazyLock<SourceType> =
    LazyLock::new(|| SourceType::Custom("css/mini-extract".into()));
  let Some(chunk) = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .get(chunk_ukey)
  else {
    return Ok(());
  };
  if chunk.kind() == ChunkKind::HotUpdate {
    return Ok(());
  }
  let Some(chunk_id) = chunk.id() else {
    return Ok(());
  };
  let output = &compilation.options.output;
  let digest_of = |source_type: &SourceType| {
    hashes
      .get(source_type)
      .map(|hasher| hasher.clone().digest(&output.hash_digest))
  };
  // the native css plugin writes a `SourceType::Css` entry for every chunk,
  // so an empty digest means "no css"; the extract entry only exists when
  // the chunk has extracted css
  let empty_css_digest = RspackHasher::from(output).digest(&output.hash_digest);
  let css_hashes = ChunkCssHashes {
    css: digest_of(&SourceType::Css).filter(|digest| *digest != empty_css_digest),
    mini_css: digest_of(&MINI_EXTRACT_CSS),
  };
  // empty entries are kept: with incremental chunks-hashes only re-hashed
  // chunks arrive here, and a chunk that just lost its css must override its
  // previous entry when the maps are merged
  self
    .collected_css_hashes
    .lock()
    .expect("should lock collected css hashes")
    .insert(chunk_id.clone(), css_hashes);
  Ok(())
}

#[plugin_hook(CompilationProcessAssets for HotModuleReplacementPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_ADDITIONAL)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  hot_update_future(self, compilation).await
}

#[inline(never)]
fn hot_update_future<'a>(
  plugin: &'a HotModuleReplacementPlugin,
  compilation: &'a mut Compilation,
) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
  // Share the large future between tracing's enabled and disabled paths instead
  // of emitting a separate copy of its state machine for each path.
  Box::pin(generate_hot_update(plugin, compilation))
}

async fn generate_hot_update(
  plugin: &HotModuleReplacementPlugin,
  compilation: &mut Compilation,
) -> Result<()> {
  // Advance the css baseline on every sealed build, mirroring the lifecycle
  // of `CompilationRecords`: merge this build's collected digests over the
  // previous snapshot (only re-hashed chunks arrive) and prune chunks gone
  // from this compilation.
  let collected = std::mem::take(
    &mut *plugin
      .collected_css_hashes
      .lock()
      .expect("should lock collected css hashes"),
  );
  let mut current_css_hashes = plugin.previous_css_hashes.borrow().clone();
  current_css_hashes.extend(collected);
  let current_siblings = Arc::new(chunk_siblings(compilation));
  current_css_hashes.retain(|chunk_id, css_hashes| {
    !css_hashes.is_empty() && current_siblings.contains_key(chunk_id)
  });
  let old_chunk_css_hashes = std::mem::replace(
    &mut *plugin.previous_css_hashes.borrow_mut(),
    current_css_hashes.clone(),
  );

  let old_siblings = {
    let recorded_hash = compilation
      .records
      .as_ref()
      .and_then(|records| records.hash.as_ref());
    let mut snapshots = plugin.chunk_siblings.borrow_mut();
    snapshots.retain(|(hash, _)| Some(hash) == recorded_hash);
    let old_siblings = snapshots.first().map(|(_, siblings)| Arc::clone(siblings));
    if let Some(hash) = &compilation.hash
      && Some(hash) != recorded_hash
    {
      snapshots.push((hash.clone(), Arc::clone(&current_siblings)));
    }
    old_siblings
  };

  let Some(records) = compilation.records.as_ref().map(Arc::clone) else {
    return Ok(());
  };
  let CompilationRecords {
    chunks: old_chunks,
    runtimes: all_old_runtime,
    modules: old_all_modules,
    runtime_modules: old_runtime_modules,
    hash: old_hash,
  } = records.as_ref();

  if let Some(old_hash) = &old_hash
    && let Some(hash) = &compilation.hash
    && old_hash == hash
  {
    return Ok(());
  }

  let mut hot_update_main_content_by_runtime = all_old_runtime
    .iter(&compilation.runtime_names)
    .map(|runtime| (runtime, HotUpdateContent::default()))
    .collect::<HashMap<_, HotUpdateContent>>();

  if hot_update_main_content_by_runtime.is_empty() {
    return Ok(());
  }

  let mut updated_runtime_modules: IdentifierSet = Default::default();
  let mut updated_chunks: HashMap<ChunkUkey, HashSet<String>> = Default::default();
  for (identifier, old_runtime_module_hash) in old_runtime_modules {
    if let Some(new_runtime_module_hash) = compilation.runtime_modules_hash.get(identifier) {
      // updated
      if new_runtime_module_hash != &old_runtime_module_hash.hash {
        updated_runtime_modules.insert(*identifier);
      }
    }
  }
  for identifier in compilation.runtime_modules.keys() {
    if !old_runtime_modules.contains_key(identifier) {
      // added
      updated_runtime_modules.insert(*identifier);
    }
  }

  let all_module_ids: HashMap<ModuleId, ModuleIdentifier> = compilation
    .module_ids_artifact
    .iter()
    .map(|(k, v)| (v.clone(), *k))
    .collect();
  let current_chunk_ukeys: ChunkIdMap<ChunkUkey> = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .iter()
    .map(|(ukey, chunk)| (chunk.expect_id().clone(), *ukey))
    .collect();
  let completely_removed_modules: HashSet<ModuleId> = old_all_modules
    .iter()
    .filter(|(module_id, chunks)| !chunks.is_empty() && !all_module_ids.contains_key(*module_id))
    .map(|(module_id, _)| module_id.clone())
    .collect();
  let changed_chunks = compilation
    .incremental
    .mutations_read(IncrementalPasses::CHUNK_ASSET)
    .map(|mutations| {
      mutations
        .iter()
        .filter_map(|mutation| match mutation {
          Mutation::ChunkSetHashes { chunk } => Some(*chunk),
          _ => None,
        })
        .collect::<HashSet<_>>()
    });

  // Track modules losing an owner so clients without a loaded replacement
  // discard their cache, even when the factory itself did not change.
  let mut removed_chunk_modules: IdentifierMap<RuntimeSpec> = Default::default();
  let graph = &compilation.build_chunk_graph_artifact;
  for (chunk_id, (old_runtime, modules)) in old_chunks {
    let current_chunk = current_chunk_ukeys
      .get(chunk_id)
      .map(|key| graph.chunk_by_ukey.expect_get(key));
    let removed = current_chunk.map_or_else(
      || old_runtime.clone(),
      |chunk| old_runtime.difference(chunk.runtime()),
    );
    if removed.is_empty() {
      continue;
    }
    for module_id in modules {
      let Some(&module) = all_module_ids.get(module_id) else {
        continue;
      };
      removed_chunk_modules
        .entry(module)
        .or_default()
        .extend(&removed);
    }
  }

  // Notify clients about changed factories and modules losing an owner,
  // including those now held only by unloaded chunks.
  // Reuse chunk invalidation, also covering new chunks and runtime changes.
  let mut candidate_chunks = HashSet::default();
  let mut candidate_modules = IdentifierSet::default();
  for (key, chunk) in graph.chunk_by_ukey.iter() {
    if changed_chunks
      .as_ref()
      .is_none_or(|chunks| chunks.contains(key))
      || old_chunks
        .get(chunk.expect_id())
        .is_none_or(|(runtime, _)| runtime != chunk.runtime())
    {
      candidate_chunks.insert(*key);
      candidate_modules.extend(graph.chunk_graph.get_chunk_modules_identifier(key));
    }
  }
  for (id, (_, modules)) in old_chunks {
    if current_chunk_ukeys
      .get(id)
      .is_none_or(|key| candidate_chunks.contains(key))
    {
      candidate_modules.extend(
        modules
          .iter()
          .filter_map(|id| all_module_ids.get(id))
          .copied(),
      );
    }
  }
  for module in candidate_modules {
    let Some(module_id) = ChunkGraph::get_module_id(&compilation.module_ids_artifact, module)
    else {
      continue;
    };
    if !old_all_modules.contains_key(module_id) {
      continue;
    }
    let owners = graph.chunk_graph.get_module_chunks(module);
    let mut changed_runtimes = RuntimeSpec::default();
    for key in owners {
      let chunk = graph.chunk_by_ukey.expect_get(key);
      if !is_module_unchanged(compilation, chunk, module) {
        changed_runtimes.extend(chunk.runtime());
      }
      if let Some(removed) = removed_chunk_modules.get(&module) {
        changed_runtimes.extend(&chunk.runtime().intersect(removed));
      }
    }
    for runtime in changed_runtimes.iter(&compilation.runtime_names) {
      let Some(content) = hot_update_main_content_by_runtime.get_mut(&runtime) else {
        continue;
      };
      let chunks = owners
        .iter()
        .map(|key| graph.chunk_by_ukey.expect_get(key))
        .filter(|chunk| {
          chunk
            .runtime()
            .contains(&compilation.runtime_names, runtime.as_str())
        })
        .collect::<Vec<_>>();
      // This runtime's surviving bootstrap chunk is necessarily installed.
      // Its ordinary update already covers the module, without extra metadata.
      if chunks.iter().any(|chunk| {
        chunk.has_runtime(&graph.chunk_group_by_ukey)
          && old_chunks
            .get(chunk.expect_id())
            .is_some_and(|(runtimes, _)| {
              runtimes.contains(&compilation.runtime_names, runtime.as_str())
            })
      }) {
        continue;
      }
      let mut ids = chunks
        .iter()
        .map(|chunk| chunk.expect_id().clone())
        .collect::<Vec<_>>();
      ids.sort_unstable();
      content.changed_modules.insert(module_id.clone(), ids);
    }
  }
  // Loading changes are independent of factory changes. A chunk the browser
  // already loaded must also load the chunks newly grouped with it, whose
  // complete payloads it has never installed.
  let mut full_update_chunks = ChunkIdSet::default();
  if let Some(old_siblings) = &old_siblings {
    for (chunk_id, siblings) in current_siblings.iter() {
      let Some(previous) = old_siblings.get(chunk_id) else {
        continue;
      };
      let chunk = graph
        .chunk_by_ukey
        .expect_get(&current_chunk_ukeys[chunk_id]);
      for sibling_id in siblings.iter().filter(|id| !previous.contains(*id)) {
        let sibling = graph
          .chunk_by_ukey
          .expect_get(&current_chunk_ukeys[sibling_id]);
        for runtime in chunk.runtime().iter(&compilation.runtime_names) {
          if !sibling
            .runtime()
            .contains(&compilation.runtime_names, runtime.as_str())
          {
            continue;
          }
          if let Some(content) = hot_update_main_content_by_runtime.get_mut(&runtime) {
            content
              .load
              .entry(chunk_id.clone())
              .or_default()
              .insert(sibling_id.clone());
            full_update_chunks.insert(sibling_id.clone());
          }
        }
      }
    }
  }
  // A removed chunk may have been the only chunk of its group, as when a chunk
  // is renamed, so no surviving sibling carries an edge. Its modules' sync
  // importers in existing chunks then need the modules' new owners. See
  // compilerCases/hmr-renamed-parent-chunk.
  let module_graph = compilation.get_module_graph();
  for (module, removed) in &removed_chunk_modules {
    let owners = graph.chunk_graph.get_module_chunks(*module);
    for connection in module_graph.get_incoming_connections(module) {
      let Some(parent) = connection.original_module_identifier else {
        continue;
      };
      if module_graph
        .get_parent_block(&connection.dependency_id)
        .is_some()
        || module_graph.is_lazy_dependency(&connection.dependency_id)
        || module_graph
          .dependency_by_id(&connection.dependency_id)
          .as_module_dependency()
          .is_some_and(|dep| dep.weak())
      {
        continue;
      }
      for runtime in removed.iter(&compilation.runtime_names) {
        let Some(spec) = RuntimeSpec::lookup_name(&compilation.runtime_names, &runtime) else {
          continue;
        };
        if !connection.is_target_active(
          module_graph,
          Some(&spec),
          &compilation.module_graph_cache_artifact,
          &compilation
            .build_module_graph_artifact
            .side_effects_state_artifact,
          &compilation.exports_info_artifact,
        ) {
          continue;
        }
        let Some(content) = hot_update_main_content_by_runtime.get_mut(&runtime) else {
          continue;
        };
        let owners = owners
          .iter()
          .map(|key| graph.chunk_by_ukey.expect_get(key))
          .filter(|chunk| {
            chunk
              .runtime()
              .contains(&compilation.runtime_names, runtime.as_str())
          })
          .collect::<Vec<_>>();
        for key in graph.chunk_graph.get_module_chunks(parent) {
          let importer = graph.chunk_by_ukey.expect_get(key);
          let importer_id = importer.expect_id();
          if !importer
            .runtime()
            .contains(&compilation.runtime_names, runtime.as_str())
            || !old_chunks.get(importer_id).is_some_and(|(runtimes, _)| {
              runtimes.contains(&compilation.runtime_names, runtime.as_str())
            })
          {
            continue;
          }
          let siblings = current_siblings.get(importer_id);
          if owners.iter().any(|owner| {
            owner.ukey() == *key || siblings.is_some_and(|ids| ids.contains(owner.expect_id()))
          }) {
            continue;
          }
          if let Some(owner) = owners.iter().min_by_key(|owner| owner.expect_id()) {
            content
              .load
              .entry(importer_id.clone())
              .or_default()
              .insert(owner.expect_id().clone());
            full_update_chunks.insert(owner.expect_id().clone());
          }
        }
      }
    }
  }
  let mut old_module_chunk_counts =
    ModuleIdMap::<usize>::with_capacity_and_hasher(old_all_modules.len(), Default::default());
  for (_, modules) in old_chunks.values() {
    for module_id in modules {
      *old_module_chunk_counts
        .entry(module_id.clone())
        .or_default() += 1;
    }
  }
  let empty_runtime = RuntimeSpec::default();
  let empty_modules = ModuleIdSet::default();
  for chunk_id in old_chunks.keys().chain(
    full_update_chunks
      .iter()
      .filter(|id| !old_chunks.contains_key(*id)),
  ) {
    let (old_runtime, old_module_ids) = old_chunks
      .get(chunk_id)
      .map_or((&empty_runtime, &empty_modules), |(runtime, modules)| {
        (runtime, modules)
      });
    let mut new_modules = vec![];
    let mut new_runtime_modules = vec![];
    let chunk_id = chunk_id.clone();
    let new_runtime: RuntimeSpec;
    let removed_from_runtime: RuntimeSpec;

    let current_chunk_ukey = current_chunk_ukeys.get(&chunk_id).copied();
    let current_chunk = current_chunk_ukey.and_then(|ukey| {
      compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .get(&ukey)
    });

    // Content-based ids such as `size`/`total-size` are reassigned when the chunk graph changes, so an id
    // can point at a different chunk than in the previous build. Merging the old chunk's modules into the
    // new chunk then renders modules with a runtime they were not generated for. Treat the current chunk as
    // a full replacement when none of the old chunk's exclusive modules survive in it. Modules shared by
    // several old chunks (such as the lazy compilation client) do not identify a chunk on their own.
    let reused_chunk_id = current_chunk_ukey.is_some_and(|ukey| {
      let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
      let mut exclusive_old_modules = old_module_ids
        .iter()
        .filter(|module_id| old_module_chunk_counts.get(*module_id) == Some(&1));
      let Some(first) = exclusive_old_modules.next() else {
        return false;
      };
      std::iter::once(first)
        .chain(exclusive_old_modules)
        .all(|old_module_id| {
          all_module_ids
            .get(old_module_id)
            .is_none_or(|module| !chunk_graph.is_module_in_chunk(module, ukey))
        })
    });

    if let Some(current_chunk) = current_chunk {
      new_runtime = current_chunk.runtime().intersect(all_old_runtime);

      if new_runtime.is_empty() {
        continue;
      }

      if old_runtime == &new_runtime
        && !full_update_chunks.contains(&chunk_id)
        && changed_chunks
          .as_ref()
          .is_some_and(|chunks| !chunks.contains(&current_chunk.ukey()))
      {
        continue;
      }

      new_modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_modules_identifier(&current_chunk.ukey())
        .iter()
        .filter_map(|&module| {
          (!is_module_unchanged(compilation, current_chunk, module)).then_some(module)
        })
        .collect::<Vec<_>>();

      new_runtime_modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_runtime_modules_in_order(&current_chunk.ukey(), compilation)
        .filter(|(module, _)| updated_runtime_modules.contains(module))
        .map(|(&module, _)| module)
        .collect::<Vec<_>>();

      removed_from_runtime = old_runtime.difference(&new_runtime);
    } else {
      removed_from_runtime = old_runtime.clone();
      new_runtime = old_runtime.clone();
    }

    let old_css_hashes = old_chunk_css_hashes.get(&chunk_id);
    let new_css_hashes = current_chunk.and_then(|_| current_css_hashes.get(&chunk_id));
    let css_update = CssUpdate::new(
      old_css_hashes.and_then(|hashes| hashes.css.as_ref()),
      new_css_hashes.and_then(|hashes| hashes.css.as_ref()),
    );
    let mini_css_update = CssUpdate::new(
      old_css_hashes.and_then(|hashes| hashes.mini_css.as_ref()),
      new_css_hashes.and_then(|hashes| hashes.mini_css.as_ref()),
    );

    for removed in removed_from_runtime.iter(&compilation.runtime_names) {
      if let Some(info) = hot_update_main_content_by_runtime.get_mut(&removed) {
        info.removed_chunk_ids.insert(chunk_id.clone());
        if old_css_hashes.is_some_and(|hashes| hashes.css.is_some()) {
          info.css_removed_chunk_ids.insert(chunk_id.clone());
        }
        if old_css_hashes.is_some_and(|hashes| hashes.mini_css.is_some()) {
          info.mini_css_removed_chunk_ids.insert(chunk_id.clone());
        }
      }
    }

    // Independent of whether the chunk carries updated js modules: a chunk
    // holding only extracted css has no js update when its stylesheet changes.
    if current_chunk.is_some() {
      for runtime in new_runtime.iter(&compilation.runtime_names) {
        if let Some(info) = hot_update_main_content_by_runtime.get_mut(&runtime) {
          if css_update == CssUpdate::Removed {
            info.css_removed_chunk_ids.insert(chunk_id.clone());
          }
          if mini_css_update == CssUpdate::Removed {
            info.mini_css_removed_chunk_ids.insert(chunk_id.clone());
          }
          if css_update == CssUpdate::Changed {
            info.css_updated_chunk_ids.insert(chunk_id.clone());
          }
          if mini_css_update == CssUpdate::Changed {
            info.mini_css_updated_chunk_ids.insert(chunk_id.clone());
          }
        }
      }
    }

    for old_module_id in old_module_ids {
      let Some(module_identifier) = all_module_ids.get(old_module_id) else {
        continue;
      };
      if removed_from_runtime.is_empty()
        && current_chunk_ukey.is_some_and(|ukey| {
          compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .is_module_in_chunk(module_identifier, ukey)
        })
      {
        continue;
      }

      let old_hashes = old_all_modules
        .get(old_module_id)
        .expect("should have module");
      let old_hash = old_hashes.get(&chunk_id);
      let runtimes = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_module_runtimes(
          *module_identifier,
          &compilation.build_chunk_graph_artifact.chunk_by_ukey,
        );
      if !reused_chunk_id && old_runtime == &new_runtime && runtimes.contains(&new_runtime) {
        let new_hash = compilation
          .code_generation_results
          .get_hash(module_identifier, Some(&new_runtime));
        if new_hash != old_hash {
          new_modules.push(*module_identifier);
        }
      }
      for removed in removed_from_runtime.iter(&compilation.runtime_names) {
        if !runtimes
          .values()
          .any(|runtime| runtime.contains(&compilation.runtime_names, removed.as_str()))
          && let Some(content) = hot_update_main_content_by_runtime.get_mut(&removed)
        {
          content.removed_modules.insert(old_module_id.clone());
        }
      }
    }

    let mut updates = Vec::new();
    if full_update_chunks.contains(&chunk_id)
      && let Some(chunk) = current_chunk
    {
      let graph = &compilation.build_chunk_graph_artifact.chunk_graph;
      let modules = graph.get_chunk_modules_identifier(&chunk.ukey());
      let runtime_modules = graph
        .get_chunk_runtime_modules_in_order(&chunk.ukey(), compilation)
        .map(|(&id, _)| id)
        .collect::<Vec<_>>();
      updates.push((
        true,
        modules.iter().copied().collect::<Vec<_>>(),
        runtime_modules,
      ));
    }
    // A reused id still gets a regular delta so chunks that are already installed receive the new module
    // factories. Only the old chunk's modules are skipped; `new_modules` is built from the current chunk.
    if !new_modules.is_empty() || !new_runtime_modules.is_empty() {
      updates.push((false, new_modules, new_runtime_modules));
    }
    for (full, new_modules, new_runtime_modules) in updates {
      let current_chunk = current_chunk_ukey.and_then(|key| {
        compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .get(&key)
      });
      let mut hot_update_chunk = Chunk::new(None, ChunkKind::HotUpdate);
      hot_update_chunk.set_id(chunk_id.clone());
      hot_update_chunk.set_runtime(if let Some(current_chunk) = current_chunk {
        current_chunk.runtime().clone()
      } else {
        new_runtime.clone()
      });
      let ukey = hot_update_chunk.ukey();

      if let Some(current_chunk) = current_chunk {
        current_chunk
          .groups()
          .iter()
          .for_each(|group| hot_update_chunk.add_group(*group))
      }

      // In webpack, there is no need to add HotUpdateChunk to compilation.chunks,
      // because HotUpdateChunk is no longer used after generating the manifest.
      //
      // However, in Rspack, we need to add HotUpdateChunk to compilation.build_chunk_graph_artifact.chunk_by_ukey
      // because during the manifest generation, HotUpdateChunk is passed to various plugins via the ukey.
      // The plugins then use the ukey to query compilation.build_chunk_graph_artifact.chunk_by_ukey to get the HotUpdateChunk instance.
      // Therefore, in Rspack, after the manifest is generated, we need to manually remove the HotUpdateChunk from compilation.chunks.
      compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .add(hot_update_chunk);

      // In webpack, compilation.chunkGraph uses a WeakMap to maintain the relationship between Chunks and Modules.
      // This means the lifecycle of these data is tied to the Chunk, and they are garbage-collected when the Chunk is.
      //
      // In Rspack, we need to manually clean up the data in compilation.build_chunk_graph_artifact.chunk_graph after HotUpdateChunk is used.
      compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .add_chunk(ukey);
      for module_identifier in &new_modules {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .connect_chunk_and_module(ukey, *module_identifier);
      }
      for runtime_module in &new_runtime_modules {
        compilation.code_generated_modules.insert(*runtime_module);
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .connect_chunk_and_runtime_module(ukey, *runtime_module);
      }

      // Replacement factories and runtime modules have the same calling convention
      // and bridge as the chunk that is already running.
      if let Some(bridge) = current_chunk_ukey
        .and_then(|original| compilation.runtime_proxy_metadata_artifact.get(&original))
        .map(|metadata| metadata.runtime_module_bridge)
        && bridge != Default::default()
      {
        compilation
          .runtime_proxy_metadata_artifact
          .entry(ukey)
          .or_default()
          .runtime_module_bridge = bridge;
      }
      let mut manifest = Vec::new();
      let mut diagnostics = Vec::new();
      compilation
        .plugin_driver
        .compilation_hooks
        .render_manifest
        .call(compilation, &ukey, &mut manifest, &mut diagnostics)
        .await?;

      compilation.runtime_proxy_metadata_artifact.remove(&ukey);
      // Manually clean up ChunkGraph and chunks
      for module_identifier in new_modules {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .disconnect_chunk_and_module(&ukey, module_identifier);
      }
      for runtime_module in new_runtime_modules {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .disconnect_chunk_and_runtime_module(&ukey, &runtime_module);
      }
      compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .remove_chunk(&ukey);
      #[allow(clippy::unwrap_used)]
      let hot_update_chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .remove(&ukey)
        .unwrap();

      compilation.extend_diagnostics(diagnostics);

      for entry in manifest {
        if full && entry.has_filename {
          continue;
        }
        let filename = if entry.has_filename {
          entry.filename.clone()
        } else {
          compilation
            .get_path(
              &compilation.options.output.hot_update_chunk_filename,
              PathData::default()
                .chunk_id_optional(hot_update_chunk.id().map(|id| id.as_str()))
                .chunk_name_optional(hot_update_chunk.name_for_filename_template())
                .hash_optional(
                  old_hash
                    .as_ref()
                    .map(|hash| hash.rendered(compilation.options.output.hash_digest_length)),
                ),
            )
            .await?
        };
        let filename = if full {
          let extension = if filename.ends_with(".mjs") {
            "mjs"
          } else {
            "js"
          };
          format!("{filename}.full.{extension}")
        } else {
          filename
        };
        let asset = CompilationAsset::new(
          Some(entry.source),
          // Reset version to make hmr generated assets always emit
          entry
            .info
            .with_hot_module_replacement(Some(true))
            .with_version(Default::default()),
        );
        if let Some(current_chunk_ukey) = current_chunk_ukey {
          updated_chunks
            .entry(current_chunk_ukey)
            .or_default()
            .insert(filename.clone());
        }
        compilation.emit_asset(filename, asset);
      }

      if !full {
        new_runtime
          .iter(&compilation.runtime_names)
          .for_each(|runtime| {
            if let Some(info) = hot_update_main_content_by_runtime.get_mut(&runtime) {
              info.updated_chunk_ids.insert(chunk_id.clone());
            }
          });
      }
    }
  }

  // update chunk files
  for (chunk_ukey, files) in updated_chunks {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get_mut(&chunk_ukey);
    for file in files {
      chunk.add_file(file);
    }
  }

  let mut hot_update_main_content_by_filename = HashMap::default();
  for (runtime, content) in hot_update_main_content_by_runtime {
    let filename = compilation
      .get_path(
        &compilation.options.output.hot_update_main_filename,
        PathData::default().runtime(runtime.as_str()).hash_optional(
          old_hash
            .as_ref()
            .map(|hash| hash.rendered(compilation.options.output.hash_digest_length)),
        ),
      )
      .await?;
    match hot_update_main_content_by_filename.entry(filename) {
      hash_map::Entry::Occupied(mut occupied_entry) => {
        let old_content: &mut HotUpdateContent = occupied_entry.get_mut();
        old_content
          .updated_chunk_ids
          .extend(content.updated_chunk_ids);
        old_content
          .removed_chunk_ids
          .extend(content.removed_chunk_ids);
        old_content.removed_modules.extend(content.removed_modules);
        for (module, chunks) in content.changed_modules {
          let owners = old_content.changed_modules.entry(module).or_default();
          owners.extend(chunks);
          owners.sort_unstable();
          owners.dedup();
        }
        for (chunk, siblings) in content.load {
          old_content.load.entry(chunk).or_default().extend(siblings);
        }
        old_content
          .css_updated_chunk_ids
          .extend(content.css_updated_chunk_ids);
        old_content
          .css_removed_chunk_ids
          .extend(content.css_removed_chunk_ids);
        old_content
          .mini_css_updated_chunk_ids
          .extend(content.mini_css_updated_chunk_ids);
        old_content
          .mini_css_removed_chunk_ids
          .extend(content.mini_css_removed_chunk_ids);
        compilation.push_diagnostic(Diagnostic::warn(
          "HotModuleReplacementPlugin".to_string(),
          r#"The configured output.hotUpdateMainFilename doesn't lead to unique filenames per runtime and HMR update differs between runtimes.
This might lead to incorrect runtime behavior of the applied update.
To fix this, make sure to include [runtime] in the output.hotUpdateMainFilename option, or use the default config."#.to_string(),
        ));
      }
      hash_map::Entry::Vacant(vacant_entry) => {
        vacant_entry.insert(content);
      }
    }
  }
  for (filename, content) in hot_update_main_content_by_filename {
    let c: Vec<ChunkId> = content.updated_chunk_ids.into_iter().collect();
    let r: Vec<ChunkId> = content.removed_chunk_ids.into_iter().collect();
    let m: Vec<ModuleId> = {
      let mut m = completely_removed_modules.clone();
      m.extend(content.removed_modules);
      m.into_iter().collect()
    };

    let mut manifest_json = serde_json::json!({
      "c": c,
      "r": r,
      "m": m,
    });
    if !content.changed_modules.is_empty() {
      let mut changed = serde_json::Map::new();
      for (module, chunks) in content.changed_modules {
        changed.insert(module.to_string(), serde_json::json!(chunks));
      }
      changed.sort_keys();
      manifest_json["changed"] = changed.into();
    }
    if !content.load.is_empty() {
      let mut load = serde_json::Map::new();
      for (chunk, siblings) in content.load {
        let mut siblings = siblings.into_iter().collect::<Vec<_>>();
        siblings.sort_unstable();
        load.insert(chunk.to_string(), serde_json::json!(siblings));
      }
      load.sort_keys();
      manifest_json["load"] = load.into();
    }
    if let Some(css) =
      css_manifest_json(content.css_updated_chunk_ids, content.css_removed_chunk_ids)
    {
      manifest_json["css"] = css;
    }
    if let Some(mini_css) = css_manifest_json(
      content.mini_css_updated_chunk_ids,
      content.mini_css_removed_chunk_ids,
    ) {
      manifest_json["miniCss"] = mini_css;
    }
    let manifest_content = manifest_json.to_string();

    compilation.emit_asset(
      filename,
      CompilationAsset::new(
        Some(
          RawStringSource::from(if compilation.options.output.module {
            format!("export default {manifest_content};")
          } else {
            manifest_content
          })
          .boxed(),
        ),
        AssetInfo::default().with_hot_module_replacement(Some(true)),
      ),
    );
  }

  Ok(())
}

#[plugin_hook(NormalModuleLoader for HotModuleReplacementPlugin)]
fn normal_module_loader(&self, context: &mut LoaderContext<RunnerContext>) -> Result<()> {
  context.hot = true;
  Ok(())
}

#[plugin_hook(NormalModuleFactoryParser for HotModuleReplacementPlugin)]
fn normal_module_factory_parser(
  &self,
  module_type: &ModuleType,
  parser: &mut Box<dyn ParserAndGenerator>,
  _parser_options: Option<&ParserOptions>,
) -> Result<()> {
  if let Some(parser) = parser.downcast_mut::<JavaScriptParserAndGenerator>() {
    if module_type.is_js_auto() || module_type.is_js_dynamic() {
      parser.add_parser_plugin(Box::new(ModuleHotReplacementParserPlugin));
    }
    if module_type.is_js_auto() || module_type.is_js_esm() {
      parser.add_parser_plugin(Box::new(ImportMetaHotReplacementParserPlugin));
    }
  } else if matches!(
    module_type,
    ModuleType::Css | ModuleType::CssAuto | ModuleType::CssGlobal | ModuleType::CssModule
  ) && let Some(parser) = parser.downcast_mut::<CssParserAndGenerator>()
  {
    parser.hot = true;
  }

  Ok(())
}

#[plugin_hook(CompilationAdditionalTreeRuntimeRequirements for HotModuleReplacementPlugin)]
async fn additional_tree_runtime_requirements(
  &self,
  compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
  _runtime_requirements: &mut RuntimeGlobals,
  runtime_modules: &mut Vec<Box<dyn RuntimeModule>>,
) -> Result<()> {
  runtime_modules
    .push(HotModuleReplacementRuntimeModule::new(&compilation.runtime_template).boxed());
  runtime_modules.push(
    HotModuleReplacementChunkVersionsRuntimeModule::new(&compilation.runtime_template).boxed(),
  );

  Ok(())
}

fn is_versioned(compilation: &Compilation, chunk: &Chunk) -> bool {
  let graph = &compilation.build_chunk_graph_artifact;
  !graph.is_runtime_chunk(chunk)
    // A shared chunk can be initial in one runtime and async in another.
    && chunk
      .groups()
      .iter()
      .any(|group| !graph.chunk_group_by_ukey.expect_get(group).is_initial())
    && graph.chunk_graph.has_chunk_module_by_source_type(
      &chunk.ukey(),
      SourceType::JavaScript,
      compilation.get_module_graph(),
    )
}

#[plugin_hook(CompilationAdditionalChunkRuntimeRequirements for HotModuleReplacementPlugin)]
fn additional_chunk_runtime_requirements(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  runtime_requirements: &mut RuntimeGlobals,
  _runtime_modules: &mut Vec<Box<dyn RuntimeModule>>,
) -> Result<()> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  if is_versioned(compilation, chunk) {
    runtime_requirements.insert(RuntimeGlobals::HMR_CHUNK_VERSIONS);
  }
  Ok(())
}

impl Plugin for HotModuleReplacementPlugin {
  fn name(&self) -> &'static str {
    "rspack.HotModuleReplacementPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .compilation_hooks
      .content_hash
      .tap(content_hash::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    ctx
      .normal_module_hooks
      .loader
      .tap(normal_module_loader::new(self));
    ctx
      .normal_module_factory_hooks
      .parser
      .tap(normal_module_factory_parser::new(self));
    ctx
      .compilation_hooks
      .additional_tree_runtime_requirements
      .tap(additional_tree_runtime_requirements::new(self));
    ctx
      .compilation_hooks
      .additional_chunk_runtime_requirements
      .tap(additional_chunk_runtime_requirements::new(self));
    Ok(())
  }
}

#[derive(Default)]
struct HotUpdateContent {
  updated_chunk_ids: ChunkIdSet,
  removed_chunk_ids: ChunkIdSet,
  removed_modules: HashSet<ModuleId>,
  changed_modules: ModuleIdMap<Vec<ChunkId>>,
  load: ChunkIdMap<ChunkIdSet>,
  css_updated_chunk_ids: ChunkIdSet,
  css_removed_chunk_ids: ChunkIdSet,
  mini_css_updated_chunk_ids: ChunkIdSet,
  mini_css_removed_chunk_ids: ChunkIdSet,
}

#[derive(Clone, Copy, PartialEq)]
enum CssUpdate {
  Changed,
  Removed,
  Unchanged,
}

impl CssUpdate {
  fn new(old: Option<&RspackHashDigest>, new: Option<&RspackHashDigest>) -> Self {
    match (old, new) {
      (old, Some(new)) if old != Some(new) => Self::Changed,
      (Some(_), None) => Self::Removed,
      _ => Self::Unchanged,
    }
  }
}

fn css_manifest_json(updated: ChunkIdSet, removed: ChunkIdSet) -> Option<serde_json::Value> {
  if updated.is_empty() && removed.is_empty() {
    return None;
  }
  let mut css = serde_json::Map::new();
  if !updated.is_empty() {
    let c: Vec<ChunkId> = updated.into_iter().collect();
    css.insert("c".to_string(), serde_json::json!(c));
  }
  if !removed.is_empty() {
    let r: Vec<ChunkId> = removed.into_iter().collect();
    css.insert("r".to_string(), serde_json::json!(r));
  }
  Some(serde_json::Value::Object(css))
}
