use std::{
  collections::BTreeMap,
  ops::Range,
  sync::{Arc, LazyLock, OnceLock},
};

use atomic_refcell::AtomicRefCell;
use rspack_collections::{Identifier, IdentifierIndexMap, IdentifierMap, IdentifierSet};
use rspack_core::{
  ApplyContext, AssetInfo, AsyncModulesArtifact, BoxModule, BuildModuleGraphArtifact, ChunkUkey,
  Compilation, CompilationAdditionalChunkRuntimeRequirements,
  CompilationAdditionalModuleRuntimeRequirements, CompilationAdditionalTreeRuntimeRequirements,
  CompilationAfterCodeGeneration, CompilationConcatenationScope, CompilationFinishModules,
  CompilationOptimizeChunkModules, CompilationOptimizeChunks, CompilationOptimizeDependencies,
  CompilationParams, CompilationProcessAssets, CompilationRuntimeRequirementInTree,
  CompilerCompilation, ConcatenatedModuleInfo, ConcatenationScope, DependenciesBlock,
  DependencyType, ExportsInfoArtifact, ExternalModule, ExternalModuleInfo, GetTargetResult,
  JavascriptParserUrl, Logger, Module, ModuleFactoryCreateData, ModuleGraph, ModuleIdentifier,
  ModuleInfo, ModuleType, NormalModuleFactoryAfterFactorize, NormalModuleFactoryParser,
  ParserAndGenerator, ParserOptions, Plugin, REQUIRE_SCOPE_GLOBALS, RuntimeCodeTemplate,
  RuntimeGlobals, RuntimeModule, SideEffectsOptimizeArtifact, SideEffectsStateArtifact, get_target,
  is_esm_dep_like,
  rspack_sources::{ReplaceSource, Source, update_content_hash},
};
use rspack_error::{Diagnostic, Result};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_hook::{plugin, plugin_hook};
use rspack_intern::Atom;
use rspack_paths::{Utf8PathBuf as PathBuf, Utf8PathExt};
use rspack_plugin_javascript::{
  JavascriptModulesRenderChunkContent, JsPlugin, RenderSource,
  dependency::{
    CommonJsExportRequireDependencyTemplate, CommonJsFullRequireDependencyTemplate,
    CommonJsRequireDependencyTemplate, ImportDependencyTemplate, RequireHeaderDependencyTemplate,
    is_static_url_target,
  },
  parser_and_generator::JavaScriptParserAndGenerator,
};
use rspack_plugin_real_content_hash::{RealContentHashPlugin, RealContentHashPluginUpdateHash};
use rspack_plugin_rslib::{
  dyn_import_external::cutout_dyn_import_externals,
  worker_external::{ExternalWorkerDependencyTemplate, cutout_worker_externals},
};
use rspack_plugin_split_chunks::CacheGroup;
use rspack_util::{
  concat_string,
  fx_hash::{FxHashMap, FxHashSet},
  placeholder::PlaceholderFinder,
};
use tokio::sync::RwLock;

use crate::{
  chunk_link::ChunkLinkContext,
  dependency::{
    ExternalBindingBailout,
    commonjs_external::{
      DirectCommonJsDependencyTemplate, DirectCommonJsExternalDependencies,
      DirectRequireHeaderDependencyTemplate, cutout_commonjs_externals,
    },
    dyn_import::DynamicImportDependencyTemplate,
  },
  esm_lib_parser_plugin::EsmLibParserPlugin,
  optimize_chunks::{
    analyze_dyn_import_targets, assign_dyn_import_chunk_short_names, ensure_entry_exports,
    extract_tla_shared_modules, mark_facade_chunks, optimize_runtime_chunks,
  },
  preserve_modules::preserve_modules,
  runtime::{
    EsmChunkLoadingRuntimeModule, EsmEnsureChunkRuntimeModule, EsmRegisterModuleRuntimeModule,
  },
};

pub static RSPACK_ESM_RUNTIME_CHUNK: &str = "RSPACK_ESM_RUNTIME";

/// What a chunk with a hashed filename contributes to the hash of the chunks importing it.
#[derive(Debug)]
pub(crate) struct ImportedChunkHash {
  digest: RspackHashDigest,
  /// ids of the chunks that can change the filename of this chunk
  imports: Vec<String>,
}

#[plugin]
#[derive(Debug, Default)]
pub struct EsmLibraryPlugin {
  pub(crate) preserve_modules: Option<PathBuf>,
  pub(crate) split_chunks: Option<Vec<CacheGroup>>,

  // module instance will hold this map till compile done, we can't mutate it,
  // normal concatenateModule just read the info from it
  // the Arc here is to for module_codegen API, which needs to render module in parallel
  // and read-only access the map, so it receives the map as an Arc
  pub(crate) concatenated_modules_map_for_codegen:
    AtomicRefCell<Arc<IdentifierIndexMap<ModuleInfo>>>,
  pub(crate) concatenated_modules_map: RwLock<IdentifierIndexMap<ModuleInfo>>,
  pub(crate) links: AtomicRefCell<FxHashMap<ChunkUkey, ChunkLinkContext>>,
  pub(crate) chunk_ids_to_ukey: AtomicRefCell<FxHashMap<String, ChunkUkey>>,
  /// chunk_id → hash, only for chunks with a hash in their filename. Computed on demand by
  /// `update_hash` and reset on each compilation.
  pub(crate) imported_chunk_hashes: AtomicRefCell<OnceLock<FxHashMap<String, ImportedChunkHash>>>,
  pub(crate) strict_export_chunks: AtomicRefCell<FxHashSet<ChunkUkey>>,
  pub(crate) all_dyn_targets: AtomicRefCell<IdentifierSet>,
  pub(crate) namespace_targets: AtomicRefCell<IdentifierSet>,
  pub(crate) direct_commonjs_external_dependencies: DirectCommonJsExternalDependencies,
  /// module_id → namespace export name in the chunk, for modules whose exports
  /// were renamed in a multi-module chunk. Written during link, read during code generation.
  pub(crate) dyn_import_ns_map: Arc<AtomicRefCell<IdentifierMap<Atom>>>,
}

impl EsmLibraryPlugin {
  pub(crate) const DIAGNOSTIC_TITLE: &str = "EsmLibraryPlugin";

  pub fn new(preserve_modules: Option<PathBuf>, split_chunks: Option<Vec<CacheGroup>>) -> Self {
    Self::new_inner(
      preserve_modules,
      split_chunks,
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
    )
  }

  async fn mark_modules(
    &self,
    compilation: &Compilation,
    module_graph: &ModuleGraph,
    exports_info_artifact: &ExportsInfoArtifact,
  ) {
    let mut modules_map = IdentifierIndexMap::default();
    let modules = module_graph.modules();
    let mut modules = modules.collect::<Vec<_>>();
    modules.sort_unstable_by_key(|(m1, _)| *m1);
    let logger = compilation.get_logger("rspack.EsmLibraryPlugin");

    for (idx, (module_identifier, module)) in modules.into_iter().enumerate() {
      // make sure all exports are provided
      let mut should_scope_hoisting = true;

      if let Some(reason) = module.get_concatenation_bailout_reason(
        module_graph,
        &compilation.build_chunk_graph_artifact.chunk_graph,
      ) {
        logger.debug(format!(
          "module {module_identifier} has bailout reason: {}",
          reason.detail(*module_identifier, compilation),
        ));
        should_scope_hoisting = false;
      }
      // TODO: support config to disable scope hoisting for non strict module
      //  else if !module.build_info().strict {
      //   logger.debug(format!("module {module_identifier} is not strict module"));
      //   should_scope_hoisting = false;
      // }
      else if module_graph
        .get_incoming_connections(module_identifier)
        .map(|conn| module_graph.dependency_by_id(&conn.dependency_id))
        .any(|dep| {
          !is_esm_dep_like(dep)
            && !match dep.dependency_type() {
              DependencyType::Entry | DependencyType::DynamicImport | DependencyType::NewWorker => {
                true
              }
              // A static `new URL()` reads only the emitted file name. Any other
              // `new-url-relative` target is read from the module registry.
              DependencyType::NewUrl => {
                matches!(dep.url_mode(), Some(JavascriptParserUrl::NewUrlRelative))
                  && is_static_url_target(module.as_ref())
              }
              _ => false,
            }
        })
      {
        logger.debug(format!(
          "module {module_identifier} is referenced by non esm dependency"
        ));
        should_scope_hoisting = false;
      }

      // Keep deferred imports in module factories so the normal ESM dependency
      // templates can emit deferred namespace objects. The hoisted linker would
      // otherwise turn these references into eager bindings or requires.
      // The wrapped-module propagation below also preserves the factories of
      // their dependencies, including transitively deferred modules.
      if should_scope_hoisting
        && module.get_dependency_ids().any(|id| {
          let dep = module_graph.dependency_by_id(id);
          dep.get_phase().is_defer()
            && matches!(
              dep.dependency_type(),
              DependencyType::EsmImport | DependencyType::EsmExportImport
            )
        })
      {
        logger.debug(format!(
          "module {module_identifier} contains a deferred esm dependency"
        ));
        should_scope_hoisting = false;
      }

      // if we reach here, check exports info
      if should_scope_hoisting {
        let exports_info = exports_info_artifact.get_exports_info_data(module_identifier);

        let relevant_exports = exports_info.get_relevant_exports(None);
        let unknown_exports = relevant_exports
          .filter(|export_info| {
            export_info.is_reexport()
              && !matches!(
                get_target(export_info, module_graph, exports_info_artifact, &|_| true),
                Some(GetTargetResult::Target(_))
              )
          })
          .collect::<Vec<_>>();

        if !unknown_exports.is_empty() {
          logger.debug(format!(
            "module {module_identifier} has unknown reexport: {:?}",
            unknown_exports.iter().map(|e| e.name()).collect::<Vec<_>>()
          ));
          should_scope_hoisting = false;
        }
      }

      if should_scope_hoisting {
        modules_map.insert(
          *module_identifier,
          ModuleInfo::Concatenated(Box::new(ConcatenatedModuleInfo {
            index: idx,
            module: *module_identifier,
            ..Default::default()
          })),
        );
      } else {
        modules_map.insert(
          *module_identifier,
          ModuleInfo::External(ExternalModuleInfo {
            index: idx,
            module: *module_identifier,
            interop_namespace_object_used: false,
            interop_namespace_object_name: None,
            interop_namespace_object2_used: false,
            interop_namespace_object2_name: None,
            interop_default_access_used: false,
            interop_default_access_name: None,
            runtime_requirements: RuntimeGlobals::default(),
            name: None,
            deferred: false,
            deferred_name: None,
            deferred_namespace_object_name: None,
            deferred_namespace_object_used: false,
          }),
        );
      }
    }

    // we should mark all wrapped modules' children as wrapped
    let mut visited = IdentifierSet::default();
    let mut stack = modules_map
      .iter()
      .filter(|(_, info)| matches!(info, ModuleInfo::External(_)))
      .map(|(id, _)| *id)
      .collect::<Vec<_>>();

    while let Some(m) = stack.pop() {
      if !visited.insert(m) {
        continue;
      }

      for dep in module_graph.get_outgoing_deps_in_order(&m) {
        let Some(dep_module) = module_graph.module_identifier_by_dependency_id(dep) else {
          continue;
        };

        if let Some(info) = modules_map.get_mut(dep_module)
          && let ModuleInfo::Concatenated(concate_info) = info
        {
          *info = ModuleInfo::External(ExternalModuleInfo {
            index: concate_info.index,
            module: concate_info.module,
            interop_namespace_object_used: false,
            interop_namespace_object_name: None,
            interop_namespace_object2_used: false,
            interop_namespace_object2_name: None,
            interop_default_access_used: false,
            interop_default_access_name: None,
            name: None,
            runtime_requirements: RuntimeGlobals::default(),
            deferred: false,
            deferred_name: None,
            deferred_namespace_object_name: None,
            deferred_namespace_object_used: false,
          });
          stack.push(*dep_module);
        }
      }
    }

    // only used for scope
    // we mutably modify data in `self.concatenated_modules_map`
    let mut map = self.concatenated_modules_map_for_codegen.borrow_mut();
    *map = Arc::new(modules_map.clone());
    drop(map);

    *self.concatenated_modules_map.write().await = modules_map;
  }
}

#[plugin_hook(CompilerCompilation for EsmLibraryPlugin, stage=100)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  compilation.set_dependency_template(
    ExternalBindingBailout::template_type(),
    Arc::new(ExternalBindingBailout),
  );
  JsPlugin::register_compilation_hooks(compilation.id(), self, |plugin, hooks| {
    hooks
      .render_chunk_content
      .tap(render_chunk_content::new(plugin));
  })
  .await;

  RealContentHashPlugin::get_compilation_hooks_mut(compilation.id())
    .borrow_mut()
    .update_hash
    .tap(update_hash::new(self));

  compilation.set_dependency_template(
    ImportDependencyTemplate::template_type(),
    Arc::new(DynamicImportDependencyTemplate {
      dyn_import_ns_map: self.dyn_import_ns_map.clone(),
    }),
  );
  for template_type in [
    CommonJsRequireDependencyTemplate::template_type(),
    CommonJsExportRequireDependencyTemplate::template_type(),
    CommonJsFullRequireDependencyTemplate::template_type(),
  ] {
    let template = compilation.get_dependency_template(template_type.clone());
    compilation.set_dependency_template(
      template_type,
      Arc::new(DirectCommonJsDependencyTemplate {
        direct_dependencies: self.direct_commonjs_external_dependencies.clone(),
        template,
      }),
    );
  }
  let require_header_template =
    compilation.get_dependency_template(RequireHeaderDependencyTemplate::template_type());
  compilation.set_dependency_template(
    RequireHeaderDependencyTemplate::template_type(),
    Arc::new(DirectRequireHeaderDependencyTemplate {
      template: require_header_template,
    }),
  );
  let worker_template = compilation.get_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::NewWorker),
  );
  compilation.set_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::NewWorker),
    Arc::new(ExternalWorkerDependencyTemplate {
      cutout_all_externals: false,
      template: worker_template,
    }),
  );
  Ok(())
}

#[plugin_hook(JavascriptModulesRenderChunkContent for EsmLibraryPlugin)]
async fn render_chunk_content(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  asset_info: &mut AssetInfo,
  runtime_template: &RuntimeCodeTemplate,
) -> Result<Option<RenderSource>> {
  self
    .render_chunk(compilation, chunk_ukey, asset_info, runtime_template)
    .await
}

#[plugin_hook(CompilationFinishModules for EsmLibraryPlugin, stage = 100)]
async fn finish_modules(
  &self,
  compilation: &Compilation,
  _async_modules_artifact: &mut AsyncModulesArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  _side_effects_state_artifact: &mut SideEffectsStateArtifact,
) -> Result<()> {
  let module_graph = compilation.get_module_graph();
  // mark all entry exports as used
  let mut entry_modules = IdentifierSet::default();
  for entry_data in compilation.entries.values() {
    entry_modules.extend(
      entry_data
        .all_dependencies()
        .filter_map(|dep| module_graph.module_identifier_by_dependency_id(dep))
        .copied(),
    );
  }

  for m in entry_modules {
    exports_info_artifact
      .get_exports_info_data_mut(&m)
      .set_used_in_unknown_way(None);
  }

  Ok(())
}

#[plugin_hook(CompilationConcatenationScope for EsmLibraryPlugin)]
async fn concatenation_scope(
  &self,
  _compilation: &Compilation,
  module: ModuleIdentifier,
) -> Result<Option<ConcatenationScope>> {
  let modules_map = self.concatenated_modules_map_for_codegen.borrow();

  let Some(current_module) = modules_map.get(&module) else {
    return Ok(None);
  };
  let ModuleInfo::Concatenated(current_module) = current_module else {
    return Ok(None);
  };
  let mut scope = ConcatenationScope::new(
    current_module.module,
    modules_map.clone(),
    current_module.as_ref().clone(),
  );
  scope.enable_codegen_data_collection();
  Ok(Some(scope))
}

#[plugin_hook(CompilationAfterCodeGeneration for EsmLibraryPlugin)]
async fn after_code_generation(
  &self,
  compilation: &Compilation,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  let mut chunk_ids_to_ukey = FxHashMap::default();

  for chunk_ukey in compilation.build_chunk_graph_artifact.chunk_by_ukey.keys() {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey);

    if let Some(id) = chunk.id() {
      chunk_ids_to_ukey.insert(id.as_str().to_string(), *chunk_ukey);
    }
  }

  *self.chunk_ids_to_ukey.borrow_mut() = chunk_ids_to_ukey;
  *self.imported_chunk_hashes.borrow_mut() = OnceLock::new();

  self.link(compilation, diagnostics).await?;
  Ok(())
}

#[plugin_hook(CompilationAdditionalModuleRuntimeRequirements for EsmLibraryPlugin)]
async fn additional_module_runtime_requirements(
  &self,
  compilation: &Compilation,
  module_identifier: &ModuleIdentifier,
  runtime_requirements: &mut RuntimeGlobals,
) -> Result<()> {
  let info_map = self.concatenated_modules_map.read().await;
  let Some(info) = info_map.get(module_identifier) else {
    return Ok(());
  };

  runtime_requirements.extend(*info.get_runtime_requirements());

  if info.get_interop_default_access_used()
    && !matches!(info, ModuleInfo::Concatenated(info)
      if EsmLibraryPlugin::selected_external(info, compilation.get_module_graph()).is_some())
  {
    runtime_requirements.insert(RuntimeGlobals::COMPAT_GET_DEFAULT_EXPORT);
  }

  if info.get_interop_namespace_object2_used() || info.get_interop_namespace_object_used() {
    runtime_requirements.insert(RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT);
  }

  Ok(())
}

#[plugin_hook(CompilationAdditionalChunkRuntimeRequirements for EsmLibraryPlugin)]
fn additional_chunk_runtime_requirements(
  &self,
  _compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  runtime_requirements: &mut RuntimeGlobals,
  _runtime_modules: &mut Vec<Box<dyn RuntimeModule>>,
) -> Result<()> {
  if let Some(chunk_link) = self.links.borrow().get(chunk_ukey)
    && chunk_link
      .required
      .values()
      .any(|interop| interop.default_access.is_some())
  {
    runtime_requirements.insert(RuntimeGlobals::COMPAT_GET_DEFAULT_EXPORT);
  }

  if let Some(link) = self.links.borrow().get(chunk_ukey) {
    let mut interops = link.required.values();
    if interops.any(|i| i.namespace_object.is_some() || i.namespace_object2.is_some()) {
      runtime_requirements.insert(RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT);
    }
  }

  // Add REQUIRE_SCOPE only when runtime_requirements actually contain globals
  // that live on the __rspack_require object (same check the runtime plugin
  // uses in handle_scope_globals). This avoids pulling in an empty
  // `var __rspack_require = {};` for chunks whose only requirements are
  // unrelated to the require scope (e.g. STARTUP_NO_DEFAULT added at tree level).
  if runtime_requirements
    .iter()
    .any(|r| REQUIRE_SCOPE_GLOBALS.contains(r))
  {
    runtime_requirements.insert(RuntimeGlobals::REQUIRE_SCOPE);
  }

  Ok(())
}

#[plugin_hook(CompilationRuntimeRequirementInTree for EsmLibraryPlugin)]
async fn runtime_requirements_in_tree(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  _all_runtime_requirements: &RuntimeGlobals,
  runtime_requirements: &RuntimeGlobals,
  _runtime_requirements_mut: &mut RuntimeGlobals,
  runtime_modules_to_add: &mut Vec<(ChunkUkey, Box<dyn RuntimeModule>)>,
) -> Result<Option<()>> {
  if runtime_requirements
    .intersects(RuntimeGlobals::MODULE_FACTORIES | RuntimeGlobals::MODULE_FACTORIES_ADD_ONLY)
  {
    runtime_modules_to_add.push((
      *chunk_ukey,
      Box::new(EsmRegisterModuleRuntimeModule::new(
        &compilation.runtime_template,
      )),
    ));
  }

  Ok(None)
}

#[plugin_hook(CompilationAdditionalTreeRuntimeRequirements for EsmLibraryPlugin, stage = -100)]
async fn additional_tree_runtime_requirements(
  &self,
  compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
  runtime_requirements: &mut RuntimeGlobals,
  runtime_modules: &mut Vec<Box<dyn RuntimeModule>>,
) -> Result<()> {
  if runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK) {
    runtime_requirements.remove(RuntimeGlobals::ENSURE_CHUNK);
    runtime_modules.push(Box::new(EsmEnsureChunkRuntimeModule::new(
      &compilation.runtime_template,
    )));
    runtime_modules.push(Box::new(EsmChunkLoadingRuntimeModule::new(
      &compilation.runtime_template,
    )));
  }

  // avoid generate startup runtime, eg. entry dependent chunk loading runtime
  runtime_requirements.insert(RuntimeGlobals::STARTUP_NO_DEFAULT);

  Ok(())
}

static RSPACK_ESM_CHUNK_PLACEHOLDER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new("__RSPACK_ESM_CHUNK_"));

/// Finds the chunk ids of the `__RSPACK_ESM_CHUNK_<id>` placeholders.
fn find_chunk_placeholders(content: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
  RSPACK_ESM_CHUNK_PLACEHOLDER.find_all(content, |rest| {
    let len = rest
      .bytes()
      .take_while(|b| !matches!(b, b'\'' | b'"' | b'\\'))
      .count();
    (len > 0).then(|| (len, &rest[..len]))
  })
}

fn get_imported_chunk_ids(source: &dyn Source) -> Vec<String> {
  find_chunk_placeholders(&source.source().into_string_lossy())
    .map(|(_, chunk_id)| chunk_id.to_string())
    .collect()
}

impl EsmLibraryPlugin {
  fn create_imported_chunk_hashes(
    &self,
    compilation: &Compilation,
  ) -> FxHashMap<String, ImportedChunkHash> {
    let mut chunk_hashes = FxHashMap::default();

    for (chunk_id, chunk_ukey) in self.chunk_ids_to_ukey.borrow().iter() {
      let Some(chunk) = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .get(chunk_ukey)
      else {
        continue;
      };
      let Some((filename, info, source)) = chunk.files().iter().find_map(|filename| {
        let asset = compilation.assets().get(filename)?;
        let info = asset.get_info();
        if !info.javascript_module.unwrap_or_default() {
          return None;
        }
        Some((filename, info, asset.get_source()?))
      }) else {
        continue;
      };

      let mut hasher = RspackHasher::from(&compilation.options.output);
      let imports = if !info.content_hash.is_empty() {
        update_content_hash(source.as_ref(), &mut hasher);
        get_imported_chunk_ids(source.as_ref())
      } else if !info.chunk_hash.is_empty() || !info.full_hash.is_empty() {
        // these hashes are final, and so is the filename
        filename.hash(&mut hasher);
        vec![]
      } else {
        // the filename never changes, so the importers don't either
        continue;
      };

      chunk_hashes.insert(
        chunk_id.clone(),
        ImportedChunkHash {
          digest: hasher.digest(&compilation.options.output.hash_digest),
          imports,
        },
      );
    }

    chunk_hashes
  }
}

/// The filenames of the imported chunks are written by `process_assets`, once all the hashes are
/// final. Hash the content of all the reachable chunks instead, otherwise a chunk would keep its
/// filename when an imported chunk is renamed. Using their content and not their new hash allows
/// circular imports between chunks.
///
/// It runs after other taps because plugins like SRI use this hook to replace their own hashes.
#[plugin_hook(RealContentHashPluginUpdateHash for EsmLibraryPlugin, stage = 100)]
async fn update_hash(
  &self,
  compilation: &Compilation,
  assets: &[Arc<dyn Source>],
  old_hash: &str,
) -> Result<Option<String>> {
  let mut pending = assets
    .iter()
    .flat_map(|asset| get_imported_chunk_ids(asset.as_ref()))
    .collect::<Vec<_>>();
  if pending.is_empty() {
    return Ok(None);
  }

  let chunk_hashes = self.imported_chunk_hashes.borrow();
  let chunk_hashes = chunk_hashes.get_or_init(|| self.create_imported_chunk_hashes(compilation));

  // sorted by chunk id to get a stable hash
  let mut reachable = BTreeMap::new();
  while let Some(chunk_id) = pending.pop() {
    if let Some(chunk_hash) = chunk_hashes.get(&chunk_id)
      && !reachable.contains_key(&chunk_id)
    {
      pending.extend(chunk_hash.imports.iter().cloned());
      reachable.insert(chunk_id, &chunk_hash.digest);
    }
  }
  if reachable.is_empty() {
    return Ok(None);
  }

  let mut hasher = RspackHasher::from(&compilation.options.output);
  for asset in assets {
    update_content_hash(asset.as_ref(), &mut hasher);
  }
  for digest in reachable.values() {
    digest.hash(&mut hasher);
  }
  let hash = hasher.digest(&compilation.options.output.hash_digest);
  Ok(Some(hash.rendered(old_hash.len()).to_string()))
}

#[plugin_hook(CompilationProcessAssets for EsmLibraryPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_AFTER_OPTIMIZE_HASH)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  let mut replaced = vec![];
  let mut removed = vec![];

  for (asset_name, asset) in compilation.assets() {
    if asset.get_info().javascript_module.unwrap_or_default() {
      let Some(source) = asset.get_source() else {
        continue;
      };

      let content = source.source().into_string_lossy();

      if asset
        .get_info()
        .extras
        .contains_key(RSPACK_ESM_RUNTIME_CHUNK)
        && content.trim().is_empty()
      {
        // remove empty runtime chunk
        removed.push(asset_name.clone());
        continue;
      }

      let mut replace_source = ReplaceSource::new(source.clone());
      let output_path = &compilation.options.output.path;
      let mut self_path = output_path.join(asset_name);

      // only use the path, pop filename
      self_path.pop();

      let chunk_ids_to_ukey = self.chunk_ids_to_ukey.borrow();

      for (range, chunk_id) in find_chunk_placeholders(&content) {
        let start = range.start as u32;
        let end = range.end as u32;
        let Some(chunk) = chunk_ids_to_ukey.get(chunk_id).map(|chunk_ukey| {
          compilation
            .build_chunk_graph_artifact
            .chunk_by_ukey
            .get(chunk_ukey)
            .expect("should have chunk for chunk ukey")
        }) else {
          return Err(rspack_error::error!(
            "chunk_id '{}' not found in chunk_ids_to_ukey. Available: {:?}",
            chunk_id,
            chunk_ids_to_ukey.keys().collect::<Vec<_>>()
          ));
        };

        let js_files = chunk
          .files()
          .iter()
          .filter(|f| {
            // find ref asset info
            let Some(asset) = compilation.assets().get(*f) else {
              return false;
            };
            asset.get_info().javascript_module.unwrap_or_default()
          })
          .collect::<Vec<_>>();
        if js_files.len() > 1 {
          return Err(rspack_error::error!(
            "chunk has more than one file: {:?}, which is not supported in esm library",
            js_files
          ));
        }
        if js_files.is_empty() {
          return Err(rspack_error::error!(
            "chunk {} should have at least one file",
            chunk_id
          ));
        }
        let chunk_path = output_path.join_child(js_files.first().expect("have at least one file"));
        let relative = chunk_path.relative_cow(self_path.as_path());
        let relative = relative.to_slash();

        // change relative path to unix style
        let import_str = if relative.starts_with("./") || relative.starts_with("../") {
          relative
        } else {
          std::borrow::Cow::Owned(concat_string!("./", relative))
        };
        replace_source.replace(start, end, import_str.into_owned(), None);
      }
      drop(chunk_ids_to_ukey);

      replaced.push((asset_name.clone(), replace_source));
    }
  }
  for (replace_name, replace_source) in replaced {
    compilation
      .assets_mut()
      .get_mut(&replace_name)
      .expect("should have asset")
      .set_source(Some(Arc::new(replace_source)));
  }
  for remove_name in removed {
    compilation.assets_mut().remove(&remove_name);
  }

  Ok(())
}

#[plugin_hook(CompilationOptimizeChunks for EsmLibraryPlugin, stage = Compilation::OPTIMIZE_CHUNKS_STAGE_ADVANCED)]
async fn optimize_chunks(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  // check if we have to generate proxy chunks
  if let Some(preserve_modules_root) = &self.preserve_modules {
    let errors = preserve_modules(preserve_modules_root, compilation).await;
    if !errors.is_empty() {
      compilation.extend_diagnostics(errors);
    }
  } else if let Some(cache_groups) = &self.split_chunks {
    crate::split_chunks::split(cache_groups, compilation).await?;
  }

  let extracted_tla_shared = extract_tla_shared_modules(compilation);
  if extracted_tla_shared {
    compilation.push_diagnostic(
      rspack_error::Diagnostic::warn(
        EsmLibraryPlugin::DIAGNOSTIC_TITLE.into(),
        "Top-level await with shared modules caused a circular dependency between async and \
       parent chunks. The shared modules have been extracted into separate chunks to break \
       the cycle. After bundling, the execution order of top-level await may differ from the \
       original source, which could lead to incorrect runtime behavior."
          .into(),
      )
      .with_title(EsmLibraryPlugin::DIAGNOSTIC_TITLE),
    );
  }

  ensure_entry_exports(compilation);
  let concate_modules_map = self.concatenated_modules_map.read().await;
  let concatenated_modules = concate_modules_map
    .iter()
    .filter(|(_, info)| matches!(info, ModuleInfo::Concatenated(_)))
    .map(|(id, _)| *id)
    .collect::<IdentifierSet>();
  drop(concate_modules_map);

  let (strict_chunks, all_dyn_targets, namespace_targets) =
    analyze_dyn_import_targets(compilation, &concatenated_modules, &self.dyn_import_ns_map);
  *self.strict_export_chunks.borrow_mut() = strict_chunks;
  *self.all_dyn_targets.borrow_mut() = all_dyn_targets;
  *self.namespace_targets.borrow_mut() = namespace_targets;

  assign_dyn_import_chunk_short_names(compilation);

  Ok(None)
}

#[plugin_hook(CompilationOptimizeChunks for EsmLibraryPlugin, stage = Compilation::OPTIMIZE_CHUNKS_STAGE_ADVANCED + 1)]
async fn optimize_runtime_chunk_hook(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  optimize_runtime_chunks(compilation);
  mark_facade_chunks(compilation);
  Ok(None)
}

#[plugin_hook(NormalModuleFactoryParser for EsmLibraryPlugin)]
fn parse(
  &self,
  module_type: &ModuleType,
  parser: &mut Box<dyn ParserAndGenerator>,
  _parser_options: Option<&ParserOptions>,
) -> Result<()> {
  if module_type.is_js_like()
    && let Some(parser) = parser.downcast_mut::<JavaScriptParserAndGenerator>()
  {
    parser.add_parser_plugin(Box::new(EsmLibParserPlugin {}));
  }
  Ok(())
}

#[plugin_hook(NormalModuleFactoryAfterFactorize for EsmLibraryPlugin)]
fn after_factorize(
  &self,
  data: &mut ModuleFactoryCreateData,
  module: &mut BoxModule,
) -> Result<()> {
  // Check if this is an external module using the existing downcast helper
  if let Some(external_module) = module.downcast_mut::<ExternalModule>()
    && external_module.resolve_external_type() == "module"
    && (external_module.get_external_type() != "modern-module"
      || data
        .dependencies
        .first()
        .is_some_and(|dependency| is_esm_dep_like(dependency.as_ref())))
  {
    // If there's an issuer, append it to the module id
    if let Some(issuer_identifier) = &data.issuer_identifier {
      let current_id = external_module.identifier();
      let new_id = Identifier::from(format!("{current_id}|{issuer_identifier}"));
      external_module.set_id(new_id);
    }
  }
  Ok(())
}

#[plugin_hook(CompilationOptimizeChunkModules for EsmLibraryPlugin, stage = 100)]
async fn optimize_chunk_modules(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  // Group duplicate external modules by (base_id, chunk) so we only merge
  // duplicates within the same chunk. Merging across chunks would cause a
  // module to appear in multiple chunks, which violates get_module_chunk's
  // single-chunk assumption.
  let mut groups: FxHashMap<(String, ChunkUkey), Vec<ModuleIdentifier>> = FxHashMap::default();
  let mg = compilation.get_module_graph();
  let cg = &compilation.build_chunk_graph_artifact.chunk_graph;

  let modules_map = self.concatenated_modules_map.read().await;

  for (id, module) in mg.modules() {
    if module.is::<ExternalModule>() {
      let id_str = id.as_str();
      if modules_map[id].is_external()
        && let Some(pipe_pos) = id_str.rfind('|')
        && let Some(chunks) = cg.try_get_module_chunks(id)
        && !chunks.is_empty()
      {
        let base = id_str[..pipe_pos].to_string();
        for &chunk in chunks {
          groups.entry((base.clone(), chunk)).or_default().push(*id);
        }
      }
    }
  }

  // Phase 2: Merge duplicates within the same chunk
  for mut module_ids in groups.into_values() {
    module_ids.sort_unstable();
    module_ids.dedup();
    if module_ids.len() <= 1 {
      continue;
    }

    let canonical_id = module_ids[0];

    let mut used_exports = FxHashSet::default();
    let mut used_in_unknown = false;

    for dup_id in &module_ids[1..] {
      let dup_id_used = compilation
        .exports_info_artifact
        .get_exports_info_data(dup_id);
      if !matches!(
        dup_id_used.other_exports_info().get_used(None),
        rspack_core::UsageState::Unused
      ) {
        used_in_unknown = true;
        break;
      } else {
        let used = dup_id_used.exports().iter().filter_map(|(name, export)| {
          if matches!(export.get_used(None), rspack_core::UsageState::Used) {
            Some(name.clone())
          } else {
            None
          }
        });

        used_exports.extend(used);
      }
    }

    if used_in_unknown {
      // used in unknown way, we should make canonical_id the same used in unknown way
      let exports_info = compilation
        .exports_info_artifact
        .get_exports_info_data_mut(&canonical_id);
      exports_info.set_used_in_unknown_way(None);
    } else {
      for name in used_exports {
        let exports_info = compilation
          .exports_info_artifact
          .get_exports_info_data_mut(&canonical_id);

        let info = exports_info.ensure_export_info(&name);
        let info = info.as_data_mut(&mut compilation.exports_info_artifact);
        info.set_used(rspack_core::UsageState::Used, None);
      }
    }

    for &dup_id in &module_ids[1..] {
      let cg = &mut compilation.build_chunk_graph_artifact.chunk_graph;
      cg.replace_module(&dup_id, &canonical_id);

      // 1. Move incoming connections from duplicate to canonical
      let mg = compilation.get_module_graph_mut();
      mg.move_module_connections(&dup_id, &canonical_id, |_, _| true);
    }
  }

  Ok(None)
}

// Cut out placement edges only after dependency optimizers have settled.
#[plugin_hook(CompilationOptimizeDependencies for EsmLibraryPlugin, stage = i32::MAX)]
async fn optimize_dependencies(
  &self,
  compilation: &Compilation,
  _side_effects_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  let direct_dependencies = cutout_commonjs_externals(build_module_graph_artifact);
  *self.direct_commonjs_external_dependencies.borrow_mut() = direct_dependencies;
  cutout_dyn_import_externals(
    false,
    compilation.options.output.module,
    build_module_graph_artifact,
  );
  cutout_worker_externals(
    false,
    compilation.options.output.module,
    build_module_graph_artifact,
  );

  self
    .mark_modules(
      compilation,
      &build_module_graph_artifact.module_graph,
      exports_info_artifact,
    )
    .await;

  Ok(None)
}

impl Plugin for EsmLibraryPlugin {
  fn apply(&self, ctx: &mut ApplyContext) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));

    ctx
      .compilation_hooks
      .finish_modules
      .tap(finish_modules::new(self));

    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));

    ctx
      .compilation_hooks
      .concatenation_scope
      .tap(concatenation_scope::new(self));

    ctx
      .compilation_hooks
      .after_code_generation
      .tap(after_code_generation::new(self));

    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));

    ctx
      .compilation_hooks
      .additional_module_runtime_requirements
      .tap(additional_module_runtime_requirements::new(self));

    ctx
      .compilation_hooks
      .additional_chunk_runtime_requirements
      .tap(additional_chunk_runtime_requirements::new(self));

    ctx
      .compilation_hooks
      .runtime_requirement_in_tree
      .tap(runtime_requirements_in_tree::new(self));

    ctx
      .compilation_hooks
      .additional_tree_runtime_requirements
      .tap(additional_tree_runtime_requirements::new(self));

    ctx
      .compilation_hooks
      .optimize_chunks
      .tap(optimize_chunks::new(self));

    ctx
      .compilation_hooks
      .optimize_chunks
      .tap(optimize_runtime_chunk_hook::new(self));

    ctx
      .compilation_hooks
      .optimize_chunk_modules
      .tap(optimize_chunk_modules::new(self));

    ctx.normal_module_factory_hooks.parser.tap(parse::new(self));
    ctx
      .normal_module_factory_hooks
      .after_factorize
      .tap(after_factorize::new(self));

    Ok(())
  }
}
