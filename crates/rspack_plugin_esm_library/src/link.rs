use std::{
  collections::{self},
  hash::BuildHasher,
  sync::{Arc, LazyLock},
};

use rayon::iter::Either;
use rspack_collections::{
  IdentifierIndexMap, IdentifierIndexSet, IdentifierMap, IdentifierSet, SsoHashSet,
};
use rspack_core::{
  ChunkGraph, ChunkInitFragments, ChunkRenderContext, ChunkUkey,
  CodeGenerationDataChunkInitFragments, CodeGenerationDataConcatenationScopeOutput,
  CodeGenerationDataPreservedAssetImport, CodeGenerationPublicPathAutoReplace, Compilation,
  ConcatenationBindingPlan, ConcatenationBindingResolver, ConcatenationBindingTarget,
  ConcatenationContext, ConcatenationInterop, ConcatenationNameAllocator, ConditionalInitFragment,
  DependenciesBlock, DependencyId, DependencyType, ExportInfo, ExportMode, ExportProvided,
  ExportsInfoArtifact, ExportsType, ExternalModule, FindTargetResult, ImportSpec, InitFragmentKey,
  ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier, ModuleInfo, NAMESPACE_OBJECT_EXPORT,
  NormalModule, RuntimeGlobals, RuntimeGlobalsRenderMode, RuntimeTemplateRenderMode,
  RuntimeVariable, SideEffectsStateArtifact, SourceType, URLStaticMode, UsageState, UsedName,
  UsedNameItem, all_runtime_module_variables, analyze_module_scope, find_target,
  get_module_directives, get_module_hashbang, property_access,
  reserved_names::RESERVED_NAMES_ATOM_SET, rspack_sources::ReplaceSource, runtime_variable_name,
  to_normal_comment,
};
use rspack_error::{Diagnostic, Result};
use rspack_intern::{Atom, AtomMap, IndexAtomSet};
use rspack_plugin_javascript::{
  JS_DEFAULT_KEYWORD, JsPlugin, RenderSource, dependency::ESMExportImportedSpecifierDependency,
};
use rspack_plugin_runtime::should_export_webpack_require_for_module_chunk_loading;
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet, FxIndexMap, FxIndexSet},
  sort::SortOwnedExt,
};

use crate::{
  EsmLibraryPlugin,
  chunk_link::{ChunkLinkContext, ExternalInterop, RawImportSource, ReExportFrom, Ref, SymbolRef},
};

pub(crate) trait GetMut<K, V> {
  fn get_mut_unwrap(&mut self, key: &K) -> &mut V;
}

impl<K, V, S> GetMut<K, V> for collections::HashMap<K, V, S>
where
  K: Eq + std::hash::Hash,
  S: BuildHasher,
{
  fn get_mut_unwrap(&mut self, key: &K) -> &mut V {
    self.get_mut(key).expect("should have value in the map")
  }
}

impl<V> GetMut<ModuleIdentifier, V> for IdentifierIndexMap<V> {
  fn get_mut_unwrap(&mut self, key: &ModuleIdentifier) -> &mut V {
    self.get_mut(key).expect("should have value in the map")
  }
}

static START_EXPORTS: LazyLock<Atom> = LazyLock::new(|| "*".into());
#[derive(Default, Debug)]
pub(crate) struct ExportsContext {
  exports: AtomMap<IndexAtomSet>,
  exported_symbols: FxHashSet<Atom>,
  dynamic_names: FxHashSet<Atom>,
  re_exports: FxIndexMap<ReExportFrom, FxHashMap<Atom, FxHashSet<Atom>>>,
}

enum EntrySource {
  Forward(ChunkUkey, Atom),
  AlreadyPublished,
}

type EntrySources = FxHashMap<(ModuleIdentifier, Atom), EntrySource>;

struct DeconflictSymbolsContext<'a> {
  runtime_module_used_names: &'a FxHashSet<Atom>,
  concatenation_context: &'a ConcatenationContext<'a>,
}

enum ExternalImportBinding {
  Default,
  Named(Atom),
  Namespace,
}

type AnalyzedModule = (ModuleInfo, Option<(ModuleIdentifier, ChunkInitFragments)>);

impl EsmLibraryPlugin {
  fn collect_init_fragments_in_render_order<'a>(
    init_fragment_groups: impl IntoIterator<Item = &'a ChunkInitFragments>,
  ) -> Vec<Box<dyn rspack_core::InitFragment>> {
    let mut ordered_fragments = Vec::new();

    for init_fragments in init_fragment_groups {
      for init_fragment in init_fragments {
        ordered_fragments.push((
          init_fragment.stage(),
          init_fragment.position(),
          ordered_fragments.len(),
          init_fragment.key().clone(),
          init_fragment.clone(),
        ));
      }
    }

    ordered_fragments.sort_unstable_by(|a, b| {
      let stage = a.0.cmp(&b.0);
      if !stage.is_eq() {
        return stage;
      }
      let position = a.1.cmp(&b.1);
      if !position.is_eq() {
        return position;
      }
      a.2.cmp(&b.2)
    });

    let mut keyed_fragments = FxIndexMap::default();
    for (_, _, _, key, init_fragment) in ordered_fragments {
      keyed_fragments
        .entry(key)
        .or_insert_with(Vec::new)
        .push(init_fragment);
    }

    keyed_fragments
      .into_iter()
      .map(|(key, fragments)| key.merge_fragments(fragments))
      .collect()
  }

  pub(super) fn is_rslib_star_reexport_fragment(key: &InitFragmentKey) -> bool {
    matches!(key, InitFragmentKey::Const(key) if key.starts_with("esm_module_reexport_star_"))
  }

  fn is_external_request_fragment(key: &InitFragmentKey) -> bool {
    matches!(key, InitFragmentKey::ModuleExternal(_)) || Self::is_rslib_star_reexport_fragment(key)
  }

  pub(super) fn parse_external_request(content: &str) -> Option<RawImportSource> {
    if let Some((source, _)) = Self::parse_module_external_namespace_import(content) {
      return Some(source);
    }
    let source = content
      .trim()
      .strip_prefix("export * from ")?
      .strip_suffix(';')?;
    serde_json::from_str(source)
      .ok()
      .map(|source| RawImportSource::Source((source, None)))
  }

  fn module_external_fragment_content(
    init_fragment: Box<dyn rspack_core::InitFragment>,
  ) -> Option<String> {
    if !Self::is_external_request_fragment(init_fragment.key()) {
      return None;
    }

    if let Ok(fragment) = init_fragment
      .clone()
      .into_any()
      .downcast::<ConditionalInitFragment>()
    {
      Some(fragment.content().to_owned())
    } else {
      init_fragment
        .clone()
        .contents(&mut ChunkRenderContext {})
        .ok()
        .map(|contents| contents.start)
    }
  }

  pub(super) fn collect_module_external_fragments_in_render_order<'a>(
    init_fragment_groups: impl IntoIterator<Item = &'a ChunkInitFragments>,
  ) -> Vec<Box<dyn rspack_core::InitFragment>> {
    let mut ordered_fragments = Vec::new();

    for init_fragments in init_fragment_groups {
      for init_fragment in init_fragments {
        if !Self::is_external_request_fragment(init_fragment.key()) {
          continue;
        }

        ordered_fragments.push((
          init_fragment.stage(),
          init_fragment.position(),
          ordered_fragments.len(),
          init_fragment.key().clone(),
          init_fragment.clone(),
        ));
      }
    }

    ordered_fragments.sort_unstable_by(|a, b| {
      let stage = a.0.cmp(&b.0);
      if !stage.is_eq() {
        return stage;
      }
      let position = a.1.cmp(&b.1);
      if !position.is_eq() {
        return position;
      }
      a.2.cmp(&b.2)
    });

    let mut rendered_keys = FxHashSet::default();
    let mut rendered_fragments = Vec::with_capacity(ordered_fragments.len());
    for (_, _, _, key, init_fragment) in ordered_fragments {
      if rendered_keys.insert(key) {
        rendered_fragments.push(init_fragment);
      }
    }

    rendered_fragments
  }

  fn parse_module_external_namespace_import(content: &str) -> Option<(RawImportSource, Atom)> {
    let content = content.trim_start();
    let content = content.strip_prefix("import * as ")?;
    let (local_name, source_clause) = content.split_once(" from ")?;
    if local_name.is_empty() {
      return None;
    }

    let source_clause = source_clause
      .lines()
      .next()
      .map(str::trim)
      .map(|line| line.trim_end_matches(';'))?;
    let (source_literal, attr) =
      if let Some((source_literal, attr)) = source_clause.split_once(" with ") {
        (source_literal, Some(format!(" with {attr}")))
      } else {
        (source_clause, None)
      };
    let source = serde_json::from_str::<String>(source_literal).ok()?;
    Some((RawImportSource::Source((source, attr)), local_name.into()))
  }

  fn collect_module_external_namespace_imports(
    init_fragments: &ChunkInitFragments,
  ) -> Vec<(RawImportSource, Atom)> {
    Self::collect_module_external_namespace_imports_in_render_order([init_fragments])
  }

  #[cfg(test)]
  fn reserve_module_external_namespace_import_locals(
    init_fragments: &ChunkInitFragments,
    used_names: &mut FxHashSet<Atom>,
    namespace_imports: Option<&mut FxHashMap<RawImportSource, Atom>>,
  ) {
    Self::reserve_module_external_namespace_import_locals_in_render_order(
      [init_fragments],
      used_names,
      namespace_imports,
    );
  }

  fn collect_module_external_namespace_imports_in_render_order<'a>(
    init_fragment_groups: impl IntoIterator<Item = &'a ChunkInitFragments>,
  ) -> Vec<(RawImportSource, Atom)> {
    Self::collect_module_external_fragments_in_render_order(init_fragment_groups)
      .into_iter()
      .filter_map(Self::module_external_fragment_content)
      .filter_map(|content| Self::parse_module_external_namespace_import(&content))
      .collect()
  }

  fn reserve_module_external_namespace_import_locals_in_render_order<'a>(
    init_fragment_groups: impl IntoIterator<Item = &'a ChunkInitFragments>,
    used_names: &mut FxHashSet<Atom>,
    namespace_imports: Option<&mut FxHashMap<RawImportSource, Atom>>,
  ) {
    let mut namespace_imports = namespace_imports;
    for (source, local_name) in
      Self::collect_module_external_namespace_imports_in_render_order(init_fragment_groups)
    {
      if let Some(namespace_imports) = namespace_imports.as_mut() {
        if namespace_imports.contains_key(&source) {
          continue;
        }
        used_names.insert(local_name.clone());
        namespace_imports.insert(source, local_name);
      } else {
        used_names.insert(local_name);
      }
    }
  }

  #[cfg(test)]
  fn reserve_init_fragment_top_level_decls(
    init_fragments: &ChunkInitFragments,
    used_names: &mut FxHashSet<Atom>,
  ) {
    Self::reserve_init_fragment_top_level_decls_in_render_order([init_fragments], used_names);
  }

  fn reserve_init_fragment_top_level_decls_in_render_order<'a>(
    init_fragment_groups: impl IntoIterator<Item = &'a ChunkInitFragments>,
    used_names: &mut FxHashSet<Atom>,
  ) {
    for init_fragment in Self::collect_init_fragments_in_render_order(init_fragment_groups) {
      used_names.extend(init_fragment.top_level_decl_symbols().iter().cloned());
    }
  }

  fn assign_external_candidate_name(
    identifier: &[Atom],
    name_allocator: &mut ConcatenationNameAllocator,
  ) -> Atom {
    name_allocator.find_new_name("", identifier)
  }

  fn register_preserved_asset_imports(
    compilation: &Compilation,
    chunk_link: &mut ChunkLinkContext,
    name_allocator: &mut ConcatenationNameAllocator,
    concatenation_context: &ConcatenationContext,
  ) {
    // Follow module externals: imports are owned by the chunk link context, so their bindings are
    // allocated before bundled top-level declarations and participate in the same deconfliction.
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&chunk_link.chunk);
    let decl_modules = chunk_link.decl_modules.iter().copied().collect::<Vec<_>>();

    for module in decl_modules {
      let code_generation_result = compilation
        .code_generation_results
        .get(&module, Some(chunk.runtime()));
      let Some(asset_import) = code_generation_result
        .data()
        .get::<CodeGenerationDataPreservedAssetImport>()
      else {
        continue;
      };

      let source = RawImportSource::Source((asset_import.request().to_string(), None));
      let binding = chunk_link
        .raw_import_stmts
        .get(&source)
        .and_then(|import_spec| import_spec.default_import.clone())
        .unwrap_or_else(|| {
          let binding =
            name_allocator.find_new_name("", concatenation_context.module_identifier(&module));
          chunk_link
            .raw_import_stmts
            .entry(source)
            .or_default()
            .default_import = Some(binding.clone());
          binding
        });

      name_allocator.insert(binding);
    }
  }

  fn strict_export_chunk(&self, chunk: ChunkUkey) -> bool {
    self.strict_export_chunks.borrow().contains(&chunk)
  }

  fn skip_entry_export(&self, name: &Atom, chunk: ChunkUkey, entry: ChunkUkey) -> bool {
    name == "__esModule" && (chunk == entry || self.strict_export_chunk(chunk))
  }

  fn add_chunk_export(
    chunk: ChunkUkey,
    local: Atom,
    exported: Atom,
    chunk_exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
    strict_exports: bool,
  ) -> Option<Atom> {
    let ctx = chunk_exports.get_mut_unwrap(&chunk);
    if !strict_exports
      && let Some(already_exported_names) = ctx.exports.get(&local)
      && !already_exported_names.is_empty()
    {
      return Some(
        already_exported_names
          .iter()
          .next()
          .expect("should have export name")
          .clone(),
      );
    }

    Self::add_chunk_export_alias(chunk, local, exported, chunk_exports, strict_exports)
  }

  fn add_chunk_export_alias(
    chunk: ChunkUkey,
    local: Atom,
    exported: Atom,
    chunk_exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
    strict_exports: bool,
  ) -> Option<Atom> {
    let ctx = chunk_exports.get_mut_unwrap(&chunk);

    // we've not exported this local symbol, check if we've already exported this symbol
    if ctx.exported_symbols.contains(&exported)
      || !strict_exports && ctx.dynamic_names.contains(&exported)
    {
      // the name is already exported and we know the exported_local is not the same
      if strict_exports {
        if let Some(already_exported_names) = ctx.exports.get(&local)
          && already_exported_names.contains(&exported)
        {
          return Some(exported);
        }

        return None;
      }

      let already_exported_names = ctx.exports.entry(local).or_default();

      // we find another name to export this symbol
      let mut idx = 0;
      let mut new_export = Atom::new(format!("{exported}_{idx}"));
      while ctx.exported_symbols.contains(&new_export) || ctx.dynamic_names.contains(&new_export) {
        idx += 1;
        new_export = format!("{exported}_{idx}").into();
      }

      ctx.exported_symbols.insert(new_export.clone());
      already_exported_names.insert(new_export.clone());
      already_exported_names.get(&new_export).cloned()
    } else {
      let already_exported_names = ctx.exports.entry(local).or_default();
      ctx.exported_symbols.insert(exported.clone());
      already_exported_names.insert(exported.clone());
      already_exported_names.get(&exported).cloned()
    }
  }

  // // orig_chunk
  // export { local_name as export_name } from 'ref_chunk'
  fn add_chunk_re_export(
    orig_chunk: ChunkUkey,
    ref_chunk: ChunkUkey,
    local_name: Atom,
    export_name: Atom,
    chunk_exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
    strict_exports: bool,
  ) -> Option<&Atom> {
    let exports_context = chunk_exports.get_mut_unwrap(&orig_chunk);

    let export_name = if !exports_context.exported_symbols.contains(&export_name) {
      export_name
    } else {
      if strict_exports {
        let from = ReExportFrom::Chunk(ref_chunk);
        let names = exports_context.re_exports.get(&from)?;
        return names.get(&local_name)?.get(&export_name);
      }
      let mut idx = 0;
      let mut new_export = Atom::new(format!("{export_name}_{idx}"));
      while exports_context.exported_symbols.contains(&new_export) {
        idx += 1;
        new_export = format!("{export_name}_{idx}").into();
      }
      new_export
    };

    exports_context.exported_symbols.insert(export_name.clone());

    let set = exports_context
      .re_exports
      .entry(ReExportFrom::Chunk(ref_chunk))
      .or_default()
      .entry(local_name)
      .or_default();

    set.insert(export_name.clone());
    Some(set.get(&export_name).expect("should have inserted"))
  }

  fn add_re_export_from_request(
    chunk: ChunkUkey,
    request: String,
    imported_name: Atom,
    export_name: Atom,
    chunk_exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
  ) {
    let ctx = chunk_exports.get_mut_unwrap(&chunk);
    ctx.exported_symbols.insert(export_name.clone());

    ctx
      .re_exports
      .entry(ReExportFrom::Request(request))
      .or_default()
      .entry(imported_name)
      .or_default()
      .insert(export_name);
  }

  pub(super) fn selected_external<'a>(
    info: &'a rspack_core::ConcatenatedModuleInfo,
    module_graph: &'a ModuleGraph,
  ) -> Option<(&'a Atom, &'a [String])> {
    info.namespace_export_symbol.as_ref()?;
    // A remapped namespace already has its own declaration and live getters.
    if info
      .internal_names
      .contains_key(info.namespace_object_name.as_ref()?)
    {
      return None;
    }
    let path = module_graph
      .module_by_identifier(&info.module)?
      .downcast_ref::<ExternalModule>()?
      .try_get_request()?
      .rest()?;
    let namespace = info
      .import_map
      .as_ref()
      .and_then(|map| map.values().find_map(|import| import.namespace.as_ref()))
      .or_else(|| {
        info
          .chunk_init_fragments
          .iter()
          .find(|fragment| matches!(fragment.key(), InitFragmentKey::ModuleExternal(_)))?
          .top_level_decl_symbols()
          .first()
      })?;
    Some((
      info.internal_names.get(namespace).unwrap_or(namespace),
      path,
    ))
  }

  fn get_external_import_source_and_binding(
    info: &rspack_core::ConcatenatedModuleInfo,
    local_name: &Atom,
  ) -> Option<(RawImportSource, ExternalImportBinding)> {
    if let Some(import_map) = info.import_map.as_ref() {
      for ((source, attr), imported_atoms) in import_map {
        let raw_import_source = RawImportSource::Source((source.clone(), attr.clone()));

        if imported_atoms
          .namespace
          .as_ref()
          .is_some_and(|namespace| namespace == local_name)
          || info.namespace_object_name.as_ref() == Some(local_name)
        {
          return Some((raw_import_source, ExternalImportBinding::Namespace));
        }

        for imported_name in &imported_atoms.specifiers {
          let internal_name = info
            .get_internal_name(imported_name)
            .unwrap_or(imported_name);
          if internal_name != local_name {
            continue;
          }

          return Some((
            raw_import_source,
            if imported_name == "default" {
              ExternalImportBinding::Default
            } else {
              ExternalImportBinding::Named(imported_name.clone())
            },
          ));
        }
      }
    }

    if info.namespace_object_name.as_ref() == Some(local_name) {
      return Self::collect_module_external_namespace_imports(&info.chunk_init_fragments)
        .into_iter()
        .next()
        .map(|(source, _)| (source, ExternalImportBinding::Namespace));
    }

    None
  }

  fn request_order_frame(
    module_graph: &ModuleGraph,
    module_infos: &IdentifierIndexMap<ModuleInfo>,
    module_id: &ModuleIdentifier,
  ) -> (std::vec::IntoIter<DependencyId>, FxHashSet<RawImportSource>) {
    let preserved_requests = module_infos
      .get(module_id)
      .and_then(|info| {
        if let ModuleInfo::Concatenated(info) = info {
          Some(&info.chunk_init_fragments)
        } else {
          None
        }
      })
      .into_iter()
      .flatten()
      .filter_map(|fragment| {
        Self::module_external_fragment_content(fragment.clone())
          .and_then(|content| Self::parse_external_request(&content))
      })
      .collect::<FxHashSet<_>>();
    let mut dependencies = module_graph
      .get_outgoing_deps_in_order(module_id)
      .filter_map(|id| {
        let dependency = module_graph.dependency_by_id(id);
        Some((dependency.source_order()?, *id))
      })
      .collect::<Vec<_>>();
    dependencies.sort_by_key(|(order, _)| *order);
    let ordered_deps = dependencies
      .into_iter()
      .map(|(_, id)| id)
      .collect::<Vec<_>>();
    (ordered_deps.into_iter(), preserved_requests)
  }

  fn collect_request_order(
    compilation: &Compilation,
    chunk_link: &mut ChunkLinkContext,
    module_infos: &IdentifierIndexMap<ModuleInfo>,
    external_module_init_fragments: &IdentifierMap<ChunkInitFragments>,
  ) {
    let module_graph = compilation.get_module_graph();
    // Walk non-external modules in this chunk in DFS dependency source order starting from
    // pre-order roots so an importer's earlier requests stay ahead of a descendant module's
    // requests (and earlier local subtrees stay ahead of later requests in the importer).
    let chunk_modules: IdentifierIndexSet = chunk_link
      .hoisted_modules
      .iter()
      .chain(&chunk_link.decl_modules)
      .copied()
      .filter(|module_id| {
        module_graph
          .module_by_identifier(module_id)
          .is_some_and(|module| !module.is::<ExternalModule>())
      })
      .sort_by_key_owned(|module_id| {
        module_graph
          .get_pre_order_index(module_id)
          .unwrap_or(u32::MAX)
      })
      .collect();

    let mut visited = IdentifierSet::default();
    let mut stack = Vec::new();
    for root in &chunk_modules {
      if !visited.insert(*root) {
        continue;
      }
      stack.push(Self::request_order_frame(module_graph, module_infos, root));
      while let Some((dependencies, preserved_requests)) = stack.last_mut() {
        let Some(dependency_id) = dependencies.next() else {
          stack.pop();
          continue;
        };
        let Some(connection) = module_graph.connection_by_dependency_id(&dependency_id) else {
          continue;
        };
        let target = connection.module_identifier();
        let target_module = module_graph
          .module_by_identifier(target)
          .expect("should have module");
        if let Some(external) = target_module.downcast_ref::<ExternalModule>() {
          let source =
            RawImportSource::Source((external.get_request().primary().to_string(), None));
          if preserved_requests.contains(&source) {
            // Rslib disables these graph edges, but the native request is still emitted.
            chunk_link.request_order.insert(source);
            continue;
          }
        }
        if !connection.is_target_active(
          module_graph,
          None,
          &compilation.module_graph_cache_artifact,
          &compilation
            .build_module_graph_artifact
            .side_effects_state_artifact,
          &compilation.exports_info_artifact,
        ) {
          continue;
        }
        if let Some(asset_import) = compilation
          .code_generation_results
          .get_one(target)
          .data()
          .get::<CodeGenerationDataPreservedAssetImport>()
        {
          chunk_link.request_order.insert(RawImportSource::Source((
            asset_import.request().to_string(),
            None,
          )));
          continue;
        }
        if let Some(target_chunks) = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .try_get_module_chunks(target)
          && target_chunks.len() == 1
          && let Some(target_chunk) = target_chunks.iter().next()
          && *target_chunk != chunk_link.chunk
        {
          // The importer requests the target chunk; native requests inside it belong to that chunk.
          chunk_link
            .request_order
            .insert(RawImportSource::Chunk(*target_chunk));
          continue;
        }
        if target_module
          .downcast_ref::<ExternalModule>()
          .is_some_and(|external| external.resolve_external_type() == "module")
        {
          let fragments = match module_infos.get(target) {
            Some(ModuleInfo::Concatenated(info)) => {
              if let Some(import_map) = &info.import_map {
                chunk_link
                  .request_order
                  .extend(import_map.keys().cloned().map(RawImportSource::Source));
              }
              Some(&info.chunk_init_fragments)
            }
            Some(ModuleInfo::External(info)) => external_module_init_fragments.get(&info.module),
            None => None,
          };
          if let Some(fragments) = fragments {
            chunk_link.request_order.extend(
              Self::collect_module_external_namespace_imports(fragments)
                .into_iter()
                .map(|(source, _)| source),
            );
          }
          continue;
        }
        if chunk_modules.contains(target) && visited.insert(*target) {
          stack.push(Self::request_order_frame(
            module_graph,
            module_infos,
            target,
          ));
        }
      }
    }
  }

  pub(crate) async fn link(
    &self,
    compilation: &Compilation,
    diagnostics: &mut Vec<Diagnostic>,
  ) -> Result<()> {
    let module_graph = compilation.get_module_graph();

    let mut concate_modules_map = self.concatenated_modules_map.write().await;
    let mut external_module_init_fragments = IdentifierMap::default();

    // analyze every modules and collect identifiers to concate_modules_map
    self
      .analyze_module(
        compilation,
        &mut concate_modules_map,
        &mut external_module_init_fragments,
      )
      .await?;

    // initialize data for link chunks
    let mut link: FxHashMap<ChunkUkey, ChunkLinkContext> = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .keys()
      .map(|ukey| {
        let modules = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_chunk_modules_identifier(ukey);

        let mut decl_modules = IdentifierIndexSet::default();
        let mut hoisted_modules = IdentifierIndexSet::default();

        for m in modules.iter() {
          if compilation
            .code_generation_results
            .get_one(m)
            .get(&SourceType::JavaScript)
            .is_none()
          {
            continue;
          }

          let info = concate_modules_map
            .get(m)
            .unwrap_or_else(|| panic!("should have set module info for {m}"));

          if matches!(info, ModuleInfo::Concatenated(_)) {
            hoisted_modules.insert(*m);
          } else {
            decl_modules.insert(*m);
          }
        }

        // sort by module identifier to get better gzip size, as similar identifiers
        // means more probably they are in the same directory, and the code is more
        // likely to be similar.
        decl_modules.sort_unstable();

        // sort scope-hoisted modules based on the post order index
        let hoisted_modules: IdentifierIndexSet = hoisted_modules
          .into_iter()
          .sort_by_key_owned(|module_id| module_graph.get_post_order_index(module_id))
          .collect();

        let chunk_link = ChunkLinkContext::new(*ukey, hoisted_modules, decl_modules);

        (*ukey, chunk_link)
      })
      .collect();

    let runtime_chunks_exporting_require_via_runtime_module = link
      .keys()
      .copied()
      .filter(|chunk_ukey| {
        should_export_webpack_require_for_module_chunk_loading(chunk_ukey, compilation)
      })
      .collect::<FxHashSet<_>>();

    for chunk_link in link.values_mut() {
      Self::collect_request_order(
        compilation,
        chunk_link,
        &concate_modules_map,
        &external_module_init_fragments,
      );
    }

    let concatenation_context =
      ConcatenationContext::prepare(&concate_modules_map, compilation, None);

    let runtime_module_used_names = Self::collect_rspack_export_runtime_used_names(compilation);
    let deconflict_context = DeconflictSymbolsContext {
      runtime_module_used_names: &runtime_module_used_names,
      concatenation_context: &concatenation_context,
    };

    for chunk_link in link.values_mut() {
      self.deconflict_symbols(
        compilation,
        &mut concate_modules_map,
        &external_module_init_fragments,
        chunk_link,
        &deconflict_context,
      );
    }

    let mut binding_resolver = ConcatenationBindingResolver {
      context: &concatenation_context,
      module_to_info_map: &mut concate_modules_map,
      normalize_export_name: Some(|module_graph, module, export_name| {
        let is_source_phase_external = module_graph
          .module_by_identifier(module)
          .and_then(|module| module.downcast_ref::<ExternalModule>())
          .is_some_and(|external_module| external_module.get_import_phase().is_source());
        if is_source_phase_external
          && export_name
            .first()
            .is_some_and(|name| name.as_str() == "default")
        {
          export_name.remove(0);
        }
      }),
    };

    // link imported specifier with exported symbol
    let mut needed_namespace_objects_by_ukey = FxHashMap::default();
    let (errors, mut exports) = self.link_imports_and_exports(
      compilation,
      &mut binding_resolver,
      &mut link,
      &runtime_chunks_exporting_require_via_runtime_module,
      &mut needed_namespace_objects_by_ukey,
    );
    diagnostics.extend(errors);

    let mut namespace_object_sources: IdentifierMap<String> = IdentifierMap::default();
    let mut namespace_re_export_star_cache = IdentifierMap::default();
    for (ukey, mut needed_namespace_objects) in needed_namespace_objects_by_ukey {
      let chunk_link = link.get_mut_unwrap(&ukey);

      // webpack require iterate the needed_namespace_objects and mutate `needed_namespace_objects`
      // at the same time, https://github.com/webpack/webpack/blob/1f99ad6367f2b8a6ef17cce0e058f7a67fb7db18/lib/optimize/ConcatenatedModule.js#L1514
      // Process the insertion-ordered set as a worklist. Newly discovered namespace objects are
      // handled in the next round without cloning all previously visited modules.
      let mut next_namespace_object = 0;
      loop {
        let round_end = needed_namespace_objects.len();
        if next_namespace_object == round_end {
          break;
        }

        for index in next_namespace_object..round_end {
          let module_info_id = needed_namespace_objects
            .get_index(index)
            .copied()
            .expect("index is within the current worklist");
          let module_info_id = &module_info_id;

          let module_info = binding_resolver.module_to_info_map[module_info_id].as_concatenated();
          let mut runtime_template = compilation.runtime_template.create_module_code_template();

          let box_module = module_graph
            .module_by_identifier(module_info_id)
            .expect("should have box module");
          let module_readable_identifier =
            box_module.readable_identifier(&compilation.options.context);
          let strict_esm_module = box_module.build_meta().strict_esm_module();

          // scope hoisted module can only exist in only 1 chunk
          // so it's safe to use module_info.namespace_object_name, which is
          // already de-conflicted
          let namespace_name = module_info.namespace_object_name.clone();

          if module_info.namespace_export_symbol.is_some() {
            continue;
          }

          let mut ns_obj = Vec::new();
          for export_info in binding_resolver
            .context
            .exports_info_artifact
            .get_exports_info_data(module_info_id)
            .exports()
            .values()
          {
            if matches!(export_info.provided(), Some(ExportProvided::NotProvided)) {
              continue;
            }

            if matches!(export_info.get_used(None), UsageState::Unused) {
              // skip useless
              continue;
            }

            if let Some(UsedNameItem::Str(used_name)) = export_info.get_used_name(None, None) {
              let Some(mut binding) = self.get_binding(
                None,
                &mut binding_resolver,
                module_info_id,
                vec![export_info.name().cloned().unwrap_or("".into())],
                &mut needed_namespace_objects,
                false,
                false,
                strict_esm_module,
                Some(true),
                &mut chunk_link.required,
                &mut chunk_link.name_allocator,
              ) else {
                continue;
              };

              if let Ref::Symbol(symbol_binding) = &mut binding {
                let target_info = binding_resolver
                  .module_to_info_map
                  .get(&symbol_binding.module);
                if matches!(target_info, Some(ModuleInfo::External(_))) {
                  chunk_link.imports.entry(symbol_binding.module).or_default();
                } else if symbol_binding.ids.is_empty()
                  && matches!(target_info, Some(ModuleInfo::Concatenated(_)))
                {
                  // For module-type externals stored as Concatenated, the raw_export_map
                  // returns bare symbol names (e.g., "readFile") that aren't local variables.
                  // When ids is empty, the symbol is directly referenced (not via property
                  // access like ns.readFile), so we need to add an import from the external
                  // source to make the binding available.
                  if let Some(ext) = module_graph
                    .module_by_identifier(&symbol_binding.module)
                    .and_then(|m| m.downcast_ref::<ExternalModule>())
                    && ext.resolve_external_type() == "module"
                  {
                    let Some((raw_import_source, import_binding)) = binding_resolver
                      .module_to_info_map
                      .get(&symbol_binding.module)
                      .and_then(|target_info| match target_info {
                        ModuleInfo::Concatenated(target_info) => {
                          Self::get_external_import_source_and_binding(
                            target_info,
                            &symbol_binding.symbol,
                          )
                        }
                        ModuleInfo::External(_) => None,
                      })
                    else {
                      continue;
                    };

                    if matches!(import_binding, ExternalImportBinding::Namespace)
                      && let Some(existing_local) = chunk_link
                        .module_external_namespace_imports
                        .get(&raw_import_source)
                    {
                      symbol_binding.symbol = existing_local.clone();
                      continue;
                    }

                    let import_spec = chunk_link
                      .raw_import_stmts
                      .entry(raw_import_source)
                      .or_default();

                    let existing_local = match &import_binding {
                      ExternalImportBinding::Default => import_spec.default_import.as_ref(),
                      ExternalImportBinding::Named(imported_name) => {
                        import_spec.atoms.get(imported_name)
                      }
                      ExternalImportBinding::Namespace => import_spec.ns_import.as_ref(),
                    };

                    if let Some(existing_local) = existing_local {
                      symbol_binding.symbol = existing_local.clone();
                    } else {
                      let local_name = if chunk_link.name_allocator.contains(&symbol_binding.symbol)
                      {
                        chunk_link
                          .name_allocator
                          .find_new_name(symbol_binding.symbol.as_str(), &[])
                      } else {
                        let local_name = symbol_binding.symbol.clone();
                        chunk_link.name_allocator.insert(local_name.clone());
                        local_name
                      };

                      match import_binding {
                        ExternalImportBinding::Default => {
                          import_spec.default_import = Some(local_name.clone());
                        }
                        ExternalImportBinding::Named(imported_name) => {
                          import_spec.atoms.insert(imported_name, local_name.clone());
                        }
                        ExternalImportBinding::Namespace => {
                          import_spec.ns_import = Some(local_name.clone());
                        }
                      }
                      symbol_binding.symbol = local_name;
                    }
                  }
                }
              }

              ns_obj.push(runtime_template.export_getter(&used_name, &binding.render()));
            }
          }
          let name = namespace_name.expect("should have name_space_name");
          let star_re_export_binding = Self::resolve_single_star_re_export_target(
            *module_info_id,
            module_graph,
            binding_resolver.context.module_graph_cache,
            &compilation
              .build_module_graph_artifact
              .side_effects_state_artifact,
            binding_resolver.context.exports_info_artifact,
            &mut namespace_re_export_star_cache,
          )
          .and_then(|target_module| {
            let target_strict_esm_module = module_graph
              .module_by_identifier(&target_module)
              .expect("should have target module")
              .build_meta()
              .strict_esm_module();

            self.get_binding(
              None,
              &mut binding_resolver,
              &target_module,
              vec![],
              &mut needed_namespace_objects,
              false,
              false,
              target_strict_esm_module,
              None,
              &mut chunk_link.required,
              &mut chunk_link.name_allocator,
            )
          });
          let star_re_export_getters = if let Some(binding) = star_re_export_binding {
            let star_exports_base = format!("{name}_starExports");
            let star_exports_name = chunk_link
              .name_allocator
              .find_new_name(star_exports_base.as_str(), &[]);

            format!(
              r#"var {} = {};
Object.keys({}).forEach(function(key) {{
  if (key !== "default" && key !== "__esModule") {{
    {}({}, {{ [key]: function() {{ return {}[key]; }} }});
  }}
}});
"#,
              star_exports_name,
              binding.render(),
              star_exports_name,
              runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS),
              name,
              star_exports_name
            )
          } else {
            String::new()
          };
          let define_getters = if !ns_obj.is_empty() {
            format!(
              "{}({}, {{ {} }});\n",
              runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS),
              name,
              ns_obj.join(",")
            )
          } else {
            String::new()
          };

          let namespace_object_source =
            if !define_getters.is_empty() || !star_re_export_getters.is_empty() {
              format!(
                r#"// NAMESPACE OBJECT: {}
var {} = {{}};
{}({});
{}{}
"#,
                module_readable_identifier,
                name,
                runtime_template.render_runtime_globals(&RuntimeGlobals::MAKE_NAMESPACE_OBJECT),
                name,
                define_getters,
                star_re_export_getters
              )
            } else {
              format!(
                r#"// NAMESPACE OBJECT: {}
var {} = {{}};
{}({});
{}
"#,
                module_readable_identifier,
                name,
                runtime_template.render_runtime_globals(&RuntimeGlobals::MAKE_NAMESPACE_OBJECT),
                name,
                define_getters
              )
            };

          let module_info =
            binding_resolver.module_to_info_map[module_info_id].as_concatenated_mut();

          namespace_object_sources.insert(*module_info_id, namespace_object_source);

          module_info
            .runtime_requirements
            .insert(*runtime_template.runtime_requirements());
        }
        next_namespace_object = round_end;
      }
    }

    // Namespace getters for import() targets can introduce additional interop bindings.
    self.link_interop_namespaces(compilation, &mut link, &mut exports)?;
    for (chunk, exports) in exports {
      let link = link.get_mut(&chunk).expect("should have chunk");
      *link.exports_mut() = exports.exports;
      *link.re_exports_mut() = exports.re_exports;
    }

    for (module, source) in namespace_object_sources {
      // Skip orphan modules — they are not in any chunk
      if compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_module_chunks(module)
        .is_empty()
      {
        continue;
      }
      let chunk = Self::get_module_chunk(module, compilation)?;
      let chunk_link = link.get_mut_unwrap(&chunk);
      chunk_link.namespace_object_sources.insert(module, source);
    }

    let mut links = self.links.borrow_mut();
    *links = link;
    Ok(())
  }

  fn link_interop_namespaces(
    &self,
    compilation: &Compilation,
    links: &mut FxHashMap<ChunkUkey, ChunkLinkContext>,
    exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
  ) -> Result<()> {
    let graph = &compilation.build_chunk_graph_artifact;
    let groups = &graph.chunk_group_by_ukey;
    let entries: FxHashSet<_> = graph
      .entrypoints
      .values()
      .map(|e| groups.expect_get(e).get_entrypoint_chunk())
      .collect();
    let public_chunk = |chunk| entries.contains(&chunk) || self.strict_export_chunk(chunk);
    let mut requests = collections::BTreeMap::<_, Vec<_>>::new();
    for (&chunk, link) in links.iter_mut() {
      for (&module, interop) in &link.required {
        for (ns, mode) in [
          (&interop.namespace_object, 2),
          (&interop.namespace_object2, 0),
        ] {
          if let Some(name) = ns {
            requests
              .entry((module, mode))
              .or_default()
              .push((chunk, Some(name.clone())));
          }
        }
      }
      for factory in &link.decl_modules {
        let code = compilation.code_generation_results.get_one(factory);
        if let Some(imports) = code
          .data()
          .get::<rspack_core::CodeGenerationDataNamespaceImports>()
        {
          // Linked references can occur inside nested factory scopes.
          if let Some(source) = code.get(&SourceType::JavaScript) {
            let js = source.source().into_string_lossy();
            let analysis = rspack_core::analyze_program_identifiers(&js, true)?;
            link.name_allocator.extend(analysis.used_names().cloned());
          }
          for (target, mode, _) in &imports.0 {
            requests
              .entry((*target, *mode))
              .or_default()
              .push((chunk, None));
          }
        }
      }
    }

    for ((module, mode), mut readers) in requests.into_iter().filter(|(_, r)| r.len() > 1) {
      let owner = Self::get_module_chunk(module, compilation)?;
      let local = readers
        .iter()
        .find(|(c, _)| *c == owner)
        .and_then(|(_, n)| n.clone());
      let cross_chunk = readers.iter().any(|(c, _)| *c != owner);
      let public = cross_chunk && (public_chunk(owner) || self.preserve_modules.is_some());
      let published = local
        .as_ref()
        .and_then(|n| exports[&owner].exports.get(n)?.first().cloned());
      if public && local.is_some() && published.is_none() {
        continue;
      }
      let mutable = compilation
        .code_generation_results
        .get_one(&module)
        .runtime_requirements()
        .contains(RuntimeGlobals::MODULE);
      // Keep require() lazy and share the current namespace if module.exports can change.
      // Public chunks must not expose an extra getter. Use their private runtime instead.
      let wrapped = readers.iter().any(|(_, n)| n.is_none());
      let lazy = local.is_none() || mutable || wrapped;
      let provider = if lazy && public {
        Self::get_runtime_chunk(owner, compilation)
      } else {
        owner
      };
      let source = links.get_mut_unwrap(&provider);
      let binding = if lazy {
        if public && (provider == owner || public_chunk(provider)) {
          continue;
        }
        let name = source.name_allocator.find_new_name("getNamespace", &[]);
        let namespace = source.name_allocator.find_new_name("namespace", &[]);
        let current = mutable.then(|| source.name_allocator.find_new_name("currentNamespace", &[]));
        source
          .namespace_initializers
          .insert(name.clone(), (namespace, mode, current));
        name
      } else {
        local.expect("eager namespace has a local binding")
      };

      let exported = if cross_chunk {
        Self::add_chunk_export(provider, binding.clone(), binding.clone(), exports, false)
          .expect("non-strict export")
      } else {
        binding.clone()
      };
      if !public || lazy {
        source
          .namespace_links
          .push((module, mode, mutable, binding.clone(), exported.clone()));
      }
      // Requests are grouped by chunk, with the hoisted binding before any factories.
      readers.dedup_by_key(|(chunk, _)| *chunk);
      for (chunk, name) in readers {
        // A public publisher must stay independent of changes to its dependents.
        if chunk == owner && (public && name.is_some() || !lazy) {
          continue;
        }
        let link = links.get_mut_unwrap(&chunk);
        let mut capture = None;
        let imported = if provider == chunk {
          binding.clone()
        } else {
          let local = if lazy {
            link.name_allocator.find_new_name(&binding, &[])
          } else {
            name.clone().expect("eager reader has a local name")
          };
          link
            .namespace_links
            .push((module, mode, mutable, exported.clone(), local.clone()));
          if provider == owner {
            let imports = link.imports.entry(module).or_default();
            imports.insert(exported.clone(), local.clone());
          } else {
            if let Some(export) = &published {
              let binding = link.name_allocator.find_new_name("published", &[]);
              let imports = link.imports.entry(module).or_default();
              imports.insert(export.clone(), binding.clone());
              link
                .namespace_links
                .push((module, mode, mutable, export.clone(), binding.clone()));
              capture = Some(binding);
            }
            let request = RawImportSource::Chunk(provider);
            let spec = link.raw_import_stmts.entry(request).or_default();
            spec.atoms.insert(exported.clone(), local.clone());
          }
          local
        };
        if wrapped {
          link
            .factory_namespaces
            .insert((module, mode), (imported.clone(), capture.clone()));
        }
        let Some(name) = name else { continue };
        let interop = &mut link.required[&module];
        if lazy {
          interop.namespace_getters.insert(name, (imported, capture));
        } else if mode == 2 {
          interop.namespace_object = None;
        } else {
          interop.namespace_object2 = None;
        }
        if !interop.uses_raw_exports
          && !interop.set_entry_module_id
          && interop.default_access.is_none()
          && interop.property_access.is_empty()
          && interop.namespace_object.is_none()
          && interop.namespace_object2.is_none()
        {
          link.required.shift_remove(&module);
        }
      }
    }
    Ok(())
  }

  pub(crate) fn get_module_chunk(
    m: ModuleIdentifier,
    compilation: &Compilation,
  ) -> rspack_error::Result<ChunkUkey> {
    let chunks = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_module_chunks(m);
    Self::validate_single_chunk(m, chunks)
  }

  fn validate_single_chunk(
    m: ModuleIdentifier,
    chunks: &SsoHashSet<ChunkUkey>,
  ) -> rspack_error::Result<ChunkUkey> {
    match chunks.len() {
      0 => Err(rspack_error::error!("module {m} is not in any chunk")),
      1 => Ok(*chunks.iter().next().expect("chunks.len() == 1")),
      _ => Err(rspack_error::error!("module {m} is in multiple chunks")),
    }
  }

  fn collect_rspack_export_runtime_used_names(compilation: &Compilation) -> FxHashSet<Atom> {
    let mut used_names = FxHashSet::default();
    let runtime_template = compilation
      .runtime_template
      .create_runtime_module_code_template();
    if runtime_template.render_mode() != RuntimeGlobalsRenderMode::RspackExport {
      return used_names;
    }

    used_names.extend(
      [
        RuntimeVariable::Require,
        RuntimeVariable::Modules,
        RuntimeVariable::ModuleCache,
        RuntimeVariable::Context,
      ]
      .map(|variable| Atom::from(runtime_variable_name(&variable))),
    );
    used_names.extend(all_runtime_module_variables().map(Atom::from));

    for (_, runtime_global) in RuntimeGlobals::all().iter_names() {
      used_names.insert(
        runtime_template
          .render_runtime_globals(&runtime_global)
          .into(),
      );
      if let Some(setter) = runtime_global.to_rspack_export_setter_name() {
        used_names.insert(setter.into());
      }
    }

    for runtime_variable in [
      RuntimeVariable::Require,
      RuntimeVariable::Context,
      RuntimeVariable::Modules,
      RuntimeVariable::ModuleCache,
      RuntimeVariable::Module,
      RuntimeVariable::Exports,
      RuntimeVariable::StartupExec,
    ] {
      used_names.insert(
        runtime_template
          .render_runtime_variable(&runtime_variable)
          .into(),
      );
    }

    used_names
  }

  fn deconflict_symbols(
    &self,
    compilation: &Compilation,
    concate_modules_map: &mut IdentifierIndexMap<ModuleInfo>,
    external_module_init_fragments: &IdentifierMap<ChunkInitFragments>,
    chunk_link: &mut ChunkLinkContext,
    deconflict_context: &DeconflictSymbolsContext<'_>,
  ) {
    let DeconflictSymbolsContext {
      runtime_module_used_names,
      concatenation_context,
    } = deconflict_context;

    let mut all_used_names: FxHashSet<Atom> = RESERVED_NAMES_ATOM_SET.clone();
    // Shared by the require bootstrap and deferred namespace runtime in both
    // runtime modes. Hoisted user bindings must not shadow this cache.
    all_used_names.insert("__rspack_deferred_exports".into());
    all_used_names.extend(runtime_module_used_names.iter().cloned());
    // Each module's `all_used_names` already includes the names of unresolved references.
    for id in &chunk_link.hoisted_modules {
      let concate_info = concate_modules_map[id].as_concatenated();
      all_used_names.extend(concate_info.all_used_names.iter().cloned());
    }

    // Pre-reserve namespace object names from dyn_import_ns_map so other
    // symbols don't claim these names during deconflict
    {
      let ns_map = self.dyn_import_ns_map.borrow();
      for id in chunk_link
        .hoisted_modules
        .iter()
        .chain(chunk_link.decl_modules.iter())
      {
        if let Some(ns_name) = ns_map.get(id) {
          all_used_names.insert(ns_name.clone());
        }
      }
    }

    let mut init_fragment_groups = vec![&chunk_link.init_fragments];
    for id in &chunk_link.decl_modules {
      match &concate_modules_map[id] {
        ModuleInfo::Concatenated(info) => {
          init_fragment_groups.push(&info.chunk_init_fragments);
        }
        ModuleInfo::External(info) => {
          if let Some(init_fragments) = external_module_init_fragments.get(&info.module) {
            init_fragment_groups.push(init_fragments);
          }
        }
      }
    }
    for id in &chunk_link.hoisted_modules {
      match &concate_modules_map[id] {
        ModuleInfo::Concatenated(info) => {
          init_fragment_groups.push(&info.chunk_init_fragments);
        }
        ModuleInfo::External(info) => {
          if let Some(init_fragments) = external_module_init_fragments.get(&info.module) {
            init_fragment_groups.push(init_fragments);
          }
        }
      }
    }
    Self::reserve_module_external_namespace_import_locals_in_render_order(
      init_fragment_groups.iter().copied(),
      &mut all_used_names,
      Some(&mut chunk_link.module_external_namespace_imports),
    );
    Self::reserve_init_fragment_top_level_decls_in_render_order(
      init_fragment_groups.iter().copied(),
      &mut all_used_names,
    );
    let mut name_allocator = ConcatenationNameAllocator::new(all_used_names);
    Self::register_preserved_asset_imports(
      compilation,
      chunk_link,
      &mut name_allocator,
      concatenation_context,
    );

    // deconflict top level symbols
    for id in chunk_link
      .hoisted_modules
      .iter()
      .chain(chunk_link.decl_modules.iter())
    {
      let info = &mut concate_modules_map[id];
      if let ModuleInfo::Concatenated(concate_info) = info {
        concate_info.internal_names.clear();

        // registered import map
        if let Some(import_map) = concate_info.import_map.take() {
          for ((source, attr), imported_atoms) in &import_map {
            let raw_import_source = RawImportSource::Source((source.clone(), attr.clone()));
            let existing_namespace_import = chunk_link
              .module_external_namespace_imports
              .get(&raw_import_source)
              .cloned();
            let mut total_imported_atoms = None;

            if imported_atoms.namespace.is_none()
              && imported_atoms.specifiers.is_empty()
              && existing_namespace_import.is_none()
            {
              total_imported_atoms = Some(
                chunk_link
                  .raw_import_stmts
                  .entry(raw_import_source.clone())
                  .or_default(),
              );
            }

            if let Some(ns_import) = &imported_atoms.namespace {
              name_allocator.insert(ns_import.clone());
              if let Some(existing_local) = existing_namespace_import.as_ref() {
                if existing_local != ns_import {
                  concate_info
                    .internal_names
                    .insert(ns_import.clone(), existing_local.clone());
                }
              } else {
                total_imported_atoms = Some(
                  chunk_link
                    .raw_import_stmts
                    .entry(raw_import_source.clone())
                    .or_default(),
                );
                total_imported_atoms
                  .as_mut()
                  .expect("should have import spec")
                  .ns_import = Some(ns_import.clone());
              }
            }

            for atom in &imported_atoms.specifiers {
              if total_imported_atoms.is_none() {
                total_imported_atoms = Some(
                  chunk_link
                    .raw_import_stmts
                    .entry(raw_import_source.clone())
                    .or_default(),
                );
              }
              let total_imported_atoms = total_imported_atoms
                .as_mut()
                .expect("should have import spec");
              let existing_name = total_imported_atoms.atoms.get(atom).or_else(|| {
                if atom == "default"
                  && let Some(default_symbol) = &total_imported_atoms.default_import
                {
                  Some(default_symbol)
                } else {
                  None
                }
              });
              let new_name = name_allocator.assign_import_binding_name(
                atom,
                existing_name,
                source,
                concate_info,
                concatenation_context,
              );

              if existing_name.is_none() {
                if atom == "default" {
                  total_imported_atoms.default_import = Some(new_name);
                } else {
                  total_imported_atoms.atoms.insert(atom.clone(), new_name);
                }
              }
            }
          }
          concate_info.import_map = Some(import_map);
        }

        name_allocator.assign_module_binding_names(concate_info, concatenation_context);

        // Handle the name passed through by namespace_export_symbol
        if let Some(ref namespace_export_symbol) = concate_info.namespace_export_symbol
          && namespace_export_symbol.starts_with(NAMESPACE_OBJECT_EXPORT)
          && namespace_export_symbol.len() > NAMESPACE_OBJECT_EXPORT.len()
        {
          let name: Atom = Atom::from(&namespace_export_symbol[NAMESPACE_OBJECT_EXPORT.len()..]);
          name_allocator.insert(name.clone());
          concate_info
            .internal_names
            .insert(namespace_export_symbol.clone(), name);
        }

        // Handle namespaceObjectName for concatenated type
        // If this module has a pre-assigned name from dyn_import_ns_map, use it directly
        let namespace_object_name = {
          let pre_assigned = {
            let ns_map = self.dyn_import_ns_map.borrow();
            ns_map.get(id).cloned()
          };
          if let Some(pre_assigned) = pre_assigned {
            name_allocator.insert(pre_assigned.clone());
            pre_assigned
          } else if let Some(ref namespace_export_symbol) = concate_info.namespace_export_symbol {
            concate_info
              .get_internal_name(namespace_export_symbol)
              .cloned()
              .unwrap_or_else(|| {
                name_allocator.find_new_name(
                  "namespaceObject",
                  concatenation_context.module_identifier(&concate_info.module),
                )
              })
          } else {
            name_allocator.find_new_name(
              "namespaceObject",
              concatenation_context.module_identifier(&concate_info.module),
            )
          }
        };
        concate_info.namespace_object_name = Some(namespace_object_name);

        name_allocator.assign_interop_names(info, concatenation_context);
      }
    }
    // Build a targeted set for external module name deconfliction:
    // Start from chunk_link.name_allocator (cross-chunk accumulated names) and add
    // names that will actually be emitted at the chunk top level. We intentionally
    // avoid using the full name allocator because it also contains original binding
    // names (e.g. `cjs`, `foo`) that are rewritten during rendering and should
    // not block external module names.
    let mut emitted_external_name_allocator = chunk_link.name_allocator.clone();
    for module in chunk_link
      .hoisted_modules
      .iter()
      .chain(chunk_link.decl_modules.iter())
    {
      match &concate_modules_map[module] {
        ModuleInfo::Concatenated(info) => {
          if let Some(name) = &info.namespace_object_name {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.interop_namespace_object_used
            && let Some(name) = &info.interop_namespace_object_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.interop_namespace_object2_used
            && let Some(name) = &info.interop_namespace_object2_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.interop_default_access_used
            && let Some(name) = &info.interop_default_access_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
        }
        ModuleInfo::External(info) => {
          if info.interop_namespace_object_used
            && let Some(name) = &info.interop_namespace_object_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.interop_namespace_object2_used
            && let Some(name) = &info.interop_namespace_object2_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.interop_default_access_used
            && let Some(name) = &info.interop_default_access_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.deferred
            && let Some(name) = &info.deferred_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
          if info.deferred_namespace_object_used
            && let Some(name) = &info.deferred_namespace_object_name
          {
            emitted_external_name_allocator.insert(name.clone());
          }
        }
      }
    }
    for import_spec in chunk_link.raw_import_stmts.values() {
      if let Some(ns) = &import_spec.ns_import {
        emitted_external_name_allocator.insert(ns.clone());
      }
      for atom in import_spec.atoms.values() {
        emitted_external_name_allocator.insert(atom.clone());
      }
      if let Some(default_import) = &import_spec.default_import {
        emitted_external_name_allocator.insert(default_import.clone());
      }
    }

    let mut external_candidate_name_allocator = emitted_external_name_allocator.clone();
    for external_module in chunk_link.decl_modules.iter() {
      let ModuleInfo::External(info) = &mut concate_modules_map[external_module] else {
        unreachable!("should be un-scope-hoisted module");
      };

      if info.name.is_none() {
        let name = Self::assign_external_candidate_name(
          concatenation_context.module_identifier(external_module),
          &mut external_candidate_name_allocator,
        );
        info.name = Some(name);
      }
    }

    name_allocator.merge(emitted_external_name_allocator);
    chunk_link.name_allocator = name_allocator;
  }

  async fn analyze_module(
    &self,
    compilation: &Compilation,
    orig_concate_modules_map: &mut IdentifierIndexMap<ModuleInfo>,
    external_module_init_fragments: &mut IdentifierMap<ChunkInitFragments>,
  ) -> Result<()> {
    let runtime_template = compilation.runtime_template.create_chunk_code_template();
    let concate_modules_map = std::mem::take(orig_concate_modules_map);
    let map = rspack_parallel::scope::<_, _>(|token| {
      for (m, info) in concate_modules_map {
        // SAFETY: caller will poll the futures
        let s = unsafe { token.used((compilation, m, info, &runtime_template)) };
        s.spawn(
          async move |(compilation, id, info, runtime_template)| -> Result<AnalyzedModule> {
            if compilation
              .build_chunk_graph_artifact
              .chunk_graph
              .get_module_chunks(m)
              .is_empty()
            {
              // orphan module
              return Ok((info, None));
            }

            let chunk_ukey = Self::get_module_chunk(m, compilation)?;

            let module_graph = compilation.get_module_graph();

            match info {
              rspack_core::ModuleInfo::External(mut external_module_info) => {
                let codegen_res = compilation.code_generation_results.get(&id, None);
                let has_javascript_source = compilation
                  .code_generation_results
                  .get(&id, None)
                  .get(&SourceType::JavaScript)
                  .is_some();
                let used_in_chunk = !compilation
                  .build_chunk_graph_artifact
                  .chunk_graph
                  .get_module_chunks(id)
                  .is_empty();
                if has_javascript_source && used_in_chunk {
                  // we use __rspack_require.add({...}) to register modules
                  external_module_info
                    .runtime_requirements
                    .insert(RuntimeGlobals::REQUIRE | RuntimeGlobals::MODULE_FACTORIES);
                }
                let chunk_init_fragments = codegen_res
                  .data()
                  .get::<CodeGenerationDataChunkInitFragments>()
                  .map_or_default(|fragments| fragments.inner().clone());
                Ok((
                  ModuleInfo::External(external_module_info),
                  if chunk_init_fragments.is_empty() {
                    None
                  } else {
                    Some((id, chunk_init_fragments))
                  },
                ))
              }
              rspack_core::ModuleInfo::Concatenated(mut concate_info) => {
                let hooks = JsPlugin::get_compilation_hooks(compilation.id());
                let hooks = hooks.read().await;

                let module = module_graph
                  .module_by_identifier(&id)
                  .expect("should have module");
                let codegen_res = compilation.code_generation_results.get(&id, None);
                let Some(js_source) = codegen_res.get(&SourceType::JavaScript) else {
                  return Ok((ModuleInfo::Concatenated(concate_info), None));
                };
                let concatenation_scope_output = codegen_res
                  .data()
                  .get::<CodeGenerationDataConcatenationScopeOutput>()
                  .expect("should have concatenation scope output for scope hoisted module");

                let mut render_source = RenderSource {
                  source: js_source.clone(),
                };
                let mut runtime_requirements = *codegen_res.runtime_requirements();

                let mut chunk_init_fragments = vec![];
                hooks
                  .render_module_content
                  .call(
                    compilation,
                    &chunk_ukey,
                    module.as_ref(),
                    &mut render_source,
                    &mut runtime_requirements,
                    &mut chunk_init_fragments,
                    runtime_template,
                  )
                  .await?;
                concatenation_scope_output.apply_to(&mut concate_info);

                let jsx = module
                  .as_ref()
                  .downcast_ref::<NormalModule>()
                  .and_then(|normal_module| {
                    normal_module.get_parser_options(&compilation.options.module)
                  })
                  .and_then(|options| {
                    options
                      .get_javascript()
                      .and_then(|js_options| js_options.jsx)
                  })
                  .unwrap_or(false);
                let source_str = render_source
                  .source
                  .source()
                  .into_string_lossy()
                  .into_owned();
                analyze_module_scope(&source_str, jsx, &mut concate_info)?;
                concate_info.source = Some(ReplaceSource::new(render_source.source.clone()));
                concate_info.runtime_requirements = runtime_requirements;
                concate_info.chunk_init_fragments = codegen_res
                  .data()
                  .get::<CodeGenerationDataChunkInitFragments>()
                  .map_or_default(|fragments| fragments.inner().clone());
                concate_info
                  .chunk_init_fragments
                  .extend(chunk_init_fragments);
                if let Some(CodeGenerationPublicPathAutoReplace(true)) =
                  codegen_res
                    .data()
                    .get::<CodeGenerationPublicPathAutoReplace>()
                {
                  concate_info.public_path_auto_replacement = Some(true);
                }
                if codegen_res.data().contains::<URLStaticMode>() {
                  concate_info.static_url_replacement = true;
                }
                Ok((ModuleInfo::Concatenated(concate_info), None))
              }
            }
          },
        )
      }
    })
    .await;

    for m in map {
      let m = m.map_err(|e| rspack_error::error!(e.to_string()))?;
      let (m, external_fragments) = m.map_err(|e| rspack_error::error!(e.to_string()))?;
      if let Some((id, init_fragments)) = external_fragments {
        external_module_init_fragments.insert(id, init_fragments);
      }
      orig_concate_modules_map.insert(m.id(), m);
    }

    Ok(())
  }

  /**
  add __rspack_require call to current chunk at top level,
  if `from` is specified, the __rspack_require will be rendered
  as the `from` module renders.
  */
  pub(crate) fn add_require<'a>(
    m: ModuleIdentifier,
    from: Option<ModuleIdentifier>,
    symbol: Option<Atom>,
    name_allocator: &mut ConcatenationNameAllocator,
    required: &'a mut IdentifierIndexMap<ExternalInterop>,
  ) -> &'a mut ExternalInterop {
    let require_info: &mut ExternalInterop = required.entry(m).or_insert(ExternalInterop {
      module: m,
      from_module: Default::default(),
      set_entry_module_id: false,
      required_symbol: None,
      uses_raw_exports: false,
      default_access: None,
      default_exported: None,
      namespace_object: None,
      namespace_object2: None,
      namespace_getters: AtomMap::with_capacity(0),
      property_access: Default::default(),
    });

    if let Some(from) = from {
      require_info.from_module.insert(from);
    }

    if require_info.required_symbol.is_none()
      && let Some(symbol) = symbol
    {
      let new_name = if name_allocator.contains(&symbol) {
        name_allocator.find_new_name(&symbol, &[])
      } else {
        name_allocator.insert(symbol.clone());
        symbol
      };

      require_info.required_symbol = Some(new_name);
    }

    require_info
  }

  fn resolve_re_export_star_from_unknown(
    module_id: ModuleIdentifier,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    collect_own_exports: bool,
    cache: &mut IdentifierMap<FxIndexSet<Either<Atom, ModuleIdentifier>>>,
  ) -> FxIndexSet<Either<Atom, ModuleIdentifier>> {
    // Memoize recursive calls to avoid redundant traversals of the same
    // module's export * chains (hot path: conn.is_active + dep.get_mode).
    if collect_own_exports && let Some(cached) = cache.get(&module_id) {
      return cached.clone();
    }

    let module = module_graph
      .module_by_identifier(&module_id)
      .expect("should have module");

    if module.is::<ExternalModule>() {
      let result: FxIndexSet<_> = std::iter::once(Either::Right(module_id)).collect();
      if collect_own_exports {
        cache.insert(module_id, result.clone());
      }
      return result;
    }

    let mut exports = if collect_own_exports {
      let exports_info = exports_info_artifact.get_exports_info_data(&module_id);
      exports_info
        .exports()
        .iter()
        .filter(|(_, export_info)| matches!(export_info.provided(), Some(ExportProvided::Provided)))
        .map(|(name, _)| Either::Left(name.clone()))
        .collect()
    } else {
      FxIndexSet::default()
    };

    for dep in module.get_dependencies() {
      let Some(conn) = module_graph.connection_by_dependency_id(dep.id()) else {
        continue;
      };

      if !conn.is_active(
        module_graph,
        None,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
      ) {
        continue;
      }

      if let Some(dep) = dep.downcast_ref::<ESMExportImportedSpecifierDependency>()
        && dep.name.is_none()
      {
        let mode = dep.get_mode(
          module_graph,
          None,
          module_graph_cache,
          exports_info_artifact,
        );

        if matches!(mode, ExportMode::DynamicReexport(_)) {
          let ref_module = conn.module_identifier();
          exports.extend(Self::resolve_re_export_star_from_unknown(
            *ref_module,
            module_graph,
            module_graph_cache,
            side_effects_state_artifact,
            exports_info_artifact,
            true,
            cache,
          ));
        }
      }
    }

    if collect_own_exports {
      cache.insert(module_id, exports.clone());
    }

    exports
  }

  fn resolve_single_star_re_export_target(
    module_id: ModuleIdentifier,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    cache: &mut IdentifierMap<FxIndexSet<Either<Atom, ModuleIdentifier>>>,
  ) -> Option<ModuleIdentifier> {
    let mut star_target = None;
    for export in Self::resolve_re_export_star_from_unknown(
      module_id,
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
      false,
      cache,
    ) {
      let Either::Right(module_id) = export else {
        continue;
      };

      match star_target {
        Some(existing) if existing != module_id => return None,
        Some(_) => {}
        None => star_target = Some(module_id),
      }
    }

    star_target
  }

  #[allow(clippy::too_many_arguments)]
  fn export_namespace_as_default(
    concate_modules_map: &mut IdentifierIndexMap<ModuleInfo>,
    entry_module: ModuleIdentifier,
    current_chunk: ChunkUkey,
    entry_chunk: ChunkUkey,
    link: &mut FxHashMap<ChunkUkey, ChunkLinkContext>,
    exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
    required: &mut IdentifierIndexMap<ExternalInterop>,
    strict_current_chunk: bool,
    allow_rename: bool,
  ) {
    let module_info = concate_modules_map
      .get_mut(&entry_module)
      .expect("should have info");

    match module_info {
      ModuleInfo::Concatenated(info) => {
        let exported = Self::add_chunk_export(
          current_chunk,
          info
            .namespace_object_name
            .clone()
            .expect("should have namespace name"),
          JS_DEFAULT_KEYWORD.clone(),
          exports,
          !allow_rename && (entry_chunk == current_chunk || strict_current_chunk),
        );

        if entry_chunk != current_chunk
          && let Some(exported) = exported
        {
          Self::add_chunk_re_export(
            entry_chunk,
            current_chunk,
            exported,
            JS_DEFAULT_KEYWORD.clone(),
            exports,
            !allow_rename,
          );
        }
      }
      ModuleInfo::External(info) => {
        info.interop_default_access_used = true;

        let chunk_link = link.get_mut_unwrap(&current_chunk);
        let required_info = Self::add_require(
          info.module,
          None,
          Some(info.name.clone().expect("should have required symbol")),
          &mut chunk_link.name_allocator,
          required,
        );

        required_info.default_access(&mut chunk_link.name_allocator);
        let symbol = required_info.default_exported(&mut chunk_link.name_allocator);
        Self::add_entry_export(
          (current_chunk, "default".into()),
          entry_chunk,
          symbol,
          JS_DEFAULT_KEYWORD.clone(),
          exports,
          strict_current_chunk,
          !allow_rename,
        );
      }
    }
  }

  fn add_entry_export(
    (chunk, source): (ChunkUkey, Atom),
    entry: ChunkUkey,
    local: Atom,
    name: Atom,
    exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
    strict_chunk: bool,
    strict_entry: bool,
  ) -> Option<Atom> {
    if chunk == entry {
      return Self::add_chunk_export(entry, local, name, exports, strict_entry);
    }
    // Only the facade owns the alias. A dynamic import can expose the source chunk directly.
    let strict = strict_entry && strict_chunk;
    let exported = Self::add_chunk_export(chunk, local, source, exports, strict)?;
    Self::add_chunk_re_export(entry, chunk, exported, name, exports, strict_entry).cloned()
  }

  fn get_same_chunk_inlined_export_binding(
    module_graph: &ModuleGraph,
    exports_info_artifact: &ExportsInfoArtifact,
    module_id: &ModuleIdentifier,
    export_name: Vec<Atom>,
    chunk_link: &ChunkLinkContext,
    concate_modules_map: &IdentifierIndexMap<ModuleInfo>,
    already_visited: &mut FxHashSet<ExportInfo>,
  ) -> Option<Atom> {
    if export_name.len() != 1 {
      return None;
    }

    if !chunk_link.hoisted_modules.contains(module_id) {
      return None;
    }

    let exports_info = exports_info_artifact.get_exports_info_data(module_id);
    let export_info = exports_info.get_export_info_without_mut_module_graph(&export_name[0]);
    let export_info_id = export_info.id();

    if !already_visited.insert(export_info_id) {
      return None;
    }

    if let Some(ModuleInfo::Concatenated(info)) = concate_modules_map.get(module_id)
      && let Some(UsedName::Inlined(_)) =
        exports_info.get_used_name(exports_info_artifact, None, &export_name)
      && let Some(direct_export) = info
        .export_map
        .as_ref()
        .and_then(|map| map.get(&export_name[0]))
    {
      return info.get_internal_name(direct_export.symbol()).cloned();
    }

    let target = find_target(
      &export_info,
      module_graph,
      exports_info_artifact,
      &|module| chunk_link.hoisted_modules.contains(module),
      already_visited,
    );

    if let FindTargetResult::ValidTarget(target) = target
      && !target.defer
      && let Some(target_export) = target.export
    {
      return Self::get_same_chunk_inlined_export_binding(
        module_graph,
        exports_info_artifact,
        &target.module,
        target_export,
        chunk_link,
        concate_modules_map,
        already_visited,
      );
    }

    None
  }

  // Resolve a direct namespace re-export for planning only. The actual binding
  // stays a property of the factory, which may have captured an earlier value.
  fn wrapped_namespace_target(
    resolver: &ConcatenationBindingResolver,
    module: ModuleIdentifier,
    name: &Atom,
  ) -> Option<ModuleIdentifier> {
    if !resolver.module_to_info_map[&module].is_external() {
      return None;
    }
    let ctx = resolver.context;
    let graph = ctx.module_graph;
    let info = ctx
      .exports_info_artifact
      .get_exports_info_data(&module)
      .exports()
      .get(name)?;
    let targets = info.get_max_target();
    let target = targets.values().next()?;
    if targets.len() != 1 || target.export.is_some() {
      return None;
    }
    let id = target.dependency?;
    let dep = graph.dependency_by_id(&id);
    let export = dep.downcast_ref::<ESMExportImportedSpecifierDependency>()?;
    if dep.get_phase().is_defer()
      || export.name.as_ref() != Some(name)
      || !export.get_ids(graph).is_empty()
    {
      return None;
    }
    let target = graph.module_identifier_by_dependency_id(&id)?;
    resolver
      .module_to_info_map
      .get(target)?
      .is_external()
      .then_some(*target)
  }

  fn collect_entry_exports(
    entry_module: ModuleIdentifier,
    compilation: &Compilation,
    binding_resolver: &ConcatenationBindingResolver,
    filter_unused: bool,
    re_export_star_cache: &mut IdentifierMap<FxIndexSet<Either<Atom, ModuleIdentifier>>>,
  ) -> (FxIndexSet<Atom>, IdentifierIndexSet) {
    let module_graph = binding_resolver.context.module_graph;

    let exports_info = binding_resolver
      .context
      .exports_info_artifact
      .get_exports_info_data(&entry_module);

    // detect reexport star
    let mut star_re_exports_modules = IdentifierIndexSet::default();

    let mut entry_exports = exports_info
      .exports()
      .iter()
      .filter(|(_, export_info)| {
        !(matches!(export_info.provided(), Some(ExportProvided::NotProvided))
          || filter_unused && matches!(export_info.get_used(None), UsageState::Unused))
      })
      .map(|(name, _)| name.clone())
      .collect::<FxIndexSet<_>>();

    Self::resolve_re_export_star_from_unknown(
      entry_module,
      module_graph,
      binding_resolver.context.module_graph_cache,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      binding_resolver.context.exports_info_artifact,
      // When filter_unused is true, own exports are already collected and filtered
      // by usage above — only collect `export *` targets here.
      // When filter_unused is false (entry modules), also collect own exports.
      !filter_unused,
      re_export_star_cache,
    )
    .iter()
    .for_each(|either| {
      match either {
        Either::Left(atom) => entry_exports.insert(atom.clone()),
        Either::Right(module_id) => star_re_exports_modules.insert(*module_id),
      };
    });

    (entry_exports, star_re_exports_modules)
  }

  #[allow(clippy::too_many_arguments)]
  fn link_entry_module_exports(
    &self,
    entry_module: ModuleIdentifier,
    current_chunk: ChunkUkey,
    entry_chunk: ChunkUkey,
    compilation: &Compilation,
    binding_resolver: &mut ConcatenationBindingResolver,
    required: &mut FxHashMap<ChunkUkey, IdentifierIndexMap<ExternalInterop>>,
    link: &mut FxHashMap<ChunkUkey, ChunkLinkContext>,
    needed_namespace_objects: &mut IdentifierIndexSet,
    sources: &EntrySources,
    exports: &mut FxHashMap<ChunkUkey, ExportsContext>,
    allow_rename: bool,
    filter: bool,
    cache: &mut IdentifierMap<FxIndexSet<Either<Atom, ModuleIdentifier>>>,
  ) -> Vec<Diagnostic> {
    let mut errors = vec![];
    let module_graph = binding_resolver.context.module_graph;

    let (entry_exports, star_re_exports_modules) =
      Self::collect_entry_exports(entry_module, compilation, binding_resolver, filter, cache);
    let module = module_graph
      .module_by_identifier(&entry_module)
      .expect("should have module");

    let exports_type = module.get_exports_type(
      module_graph,
      binding_resolver.context.module_graph_cache,
      binding_resolver.context.exports_info_artifact,
      module.build_meta().strict_esm_module(),
    );

    if matches!(exports_type, ExportsType::DefaultOnly) {
      Self::export_namespace_as_default(
        &mut *binding_resolver.module_to_info_map,
        entry_module,
        current_chunk,
        entry_chunk,
        link,
        exports,
        required.entry(current_chunk).or_default(),
        self.strict_export_chunk(current_chunk),
        allow_rename,
      );
    } else {
      for name in entry_exports {
        if !allow_rename && self.skip_entry_export(&name, current_chunk, entry_chunk) {
          // no need to keep __esModule for esm output
          continue;
        }

        let allow_rename = allow_rename
          && (binding_resolver.module_to_info_map[&entry_module].is_external()
            || !exports[&entry_chunk].dynamic_names.contains(&name));
        let source = match sources.get(&(entry_module, name.clone())) {
          Some(EntrySource::AlreadyPublished) => continue,
          Some(EntrySource::Forward(chunk, name)) => Some((*chunk, name.clone())),
          None => None,
        };
        let source_chunk = source.as_ref().map_or(current_chunk, |s| s.0);
        let required = required.entry(source_chunk).or_default();
        let chunk_link = link.get_mut_unwrap(&source_chunk);
        let Some(binding) = self.get_binding(
          None,
          binding_resolver,
          &entry_module,
          vec![name.clone()],
          needed_namespace_objects,
          false,
          false,
          module.build_meta().strict_esm_module(),
          None,
          required,
          &mut chunk_link.name_allocator,
        ) else {
          continue;
        };

        match binding {
          Ref::Symbol(symbol_binding) => {
            let ref_chunk = match Self::get_module_chunk(symbol_binding.module, compilation) {
              Ok(c) => c,
              Err(e) => {
                errors.push(e.into());
                continue;
              }
            };
            let ref_info = &mut binding_resolver.module_to_info_map[&symbol_binding.module];

            match ref_info {
              ModuleInfo::External(_) => {
                // The chunk rendering the require already imports the module factory.
                let required_info = &mut required[&symbol_binding.module];

                let export_name = if let Some(id) = symbol_binding.ids.first() {
                  required_info.property_access(id, &mut chunk_link.name_allocator)
                } else if let Some(default_access) = &required_info.default_access
                  && default_access == &symbol_binding.symbol
                {
                  required_info.default_exported(&mut chunk_link.name_allocator)
                } else {
                  symbol_binding.symbol
                };

                let exported = Self::add_entry_export(
                  source.unwrap_or_else(|| (current_chunk, name.clone())),
                  entry_chunk,
                  export_name,
                  name.clone(),
                  exports,
                  self.strict_export_chunk(source_chunk),
                  !allow_rename,
                );

                if exported.is_none() && !allow_rename {
                  errors.push(
                    rspack_error::error!(
                      "Entry {entry_module} has conflict exports: {name} has already been exported"
                    )
                    .into(),
                  );
                }
              }
              ModuleInfo::Concatenated(info) => {
                // A configured external property may be absent at runtime. Keep
                // the namespace lookup here, since a named re-export would fail to link.
                let local_name = if symbol_binding.ids.is_empty()
                  && info.interop_default_access_name.as_ref() != Some(&symbol_binding.symbol)
                {
                  symbol_binding.symbol
                } else {
                  let ref_chunk_link = link.get_mut_unwrap(&ref_chunk);
                  let new_name = ref_chunk_link.name_allocator.find_new_name(&name, &[]);
                  ref_chunk_link
                    .decl_before_exports
                    .insert(format!("var {new_name} = {};\n", symbol_binding.render()));

                  new_name
                };

                let exported = Self::add_chunk_export(
                  ref_chunk,
                  local_name,
                  name.clone(),
                  exports,
                  !allow_rename
                    && (ref_chunk == entry_chunk || self.strict_export_chunk(ref_chunk)),
                );

                // Several entry defaults can share a chunk. Only the one that
                // retained the public name "default" determines its syntax.
                if symbol_binding.is_live_binding
                  && exported.as_ref().is_some_and(|name| name == "default")
                {
                  link.get_mut_unwrap(&ref_chunk).default_export_is_binding = true;
                }

                if exported.is_none()
                  && !allow_rename
                  && (ref_chunk == entry_chunk || self.strict_export_chunk(ref_chunk))
                {
                  errors.push(
                    rspack_error::error!(
                      "Entry {entry_module} has conflict exports: {name} has already been exported"
                    )
                    .into(),
                  );
                }

                if ref_chunk != entry_chunk
                  && let Some(exported) = exported
                {
                  Self::add_chunk_re_export(
                    entry_chunk,
                    ref_chunk,
                    exported,
                    name,
                    exports,
                    !allow_rename,
                  );
                }
              }
            }
          }
          Ref::Inline(inlined_value) => {
            let current_chunk_link = link
              .get(&current_chunk)
              .expect("should have current chunk link");
            if let Some(local_name) = Self::get_same_chunk_inlined_export_binding(
              module_graph,
              binding_resolver.context.exports_info_artifact,
              &entry_module,
              vec![name.clone()],
              current_chunk_link,
              binding_resolver.module_to_info_map,
              &mut Default::default(),
            ) {
              let exported = Self::add_chunk_export_alias(
                current_chunk,
                local_name,
                name.clone(),
                exports,
                !allow_rename
                  && (current_chunk == entry_chunk || self.strict_export_chunk(current_chunk)),
              );

              if exported.is_none()
                && !allow_rename
                && (current_chunk == entry_chunk || self.strict_export_chunk(current_chunk))
              {
                errors.push(
                  rspack_error::error!(
                    "Entry {entry_module} has conflict exports: {name} has already been exported"
                  )
                  .into(),
                );
              }

              if current_chunk != entry_chunk
                && let Some(exported) = exported
              {
                Self::add_chunk_re_export(
                  entry_chunk,
                  current_chunk,
                  exported,
                  name,
                  exports,
                  !allow_rename,
                );
              }

              continue;
            }

            let entry_chunk_link = link.get_mut_unwrap(&entry_chunk);
            let new_name = entry_chunk_link.name_allocator.find_new_name(
              &name,
              binding_resolver.context.module_identifier(&entry_module),
            );
            if Self::add_chunk_export(
              entry_chunk,
              new_name.clone(),
              name.clone(),
              exports,
              !allow_rename,
            )
            .is_some()
            {
              entry_chunk_link
                .decl_before_exports
                .insert(format!("var {new_name} = {inlined_value};\n"));
            }
          }
        }
      }

      if matches!(exports_type, ExportsType::DefaultWithNamed) {
        Self::export_namespace_as_default(
          &mut *binding_resolver.module_to_info_map,
          entry_module,
          current_chunk,
          entry_chunk,
          link,
          exports,
          required.entry(current_chunk).or_default(),
          self.strict_export_chunk(current_chunk),
          allow_rename,
        );
      }
    }

    let entry_chunk_link = link.get_mut_unwrap(&entry_chunk);

    for id in star_re_exports_modules {
      let external_module = module_graph
        .module_by_identifier(&id)
        .expect("should have module")
        .downcast_ref::<ExternalModule>()
        .expect("should be external module");
      if external_module.resolve_external_type() != "module" {
        continue;
      }
      entry_chunk_link
        .raw_star_exports
        .entry(external_module.get_request().primary().into())
        .or_default()
        .insert(START_EXPORTS.clone());
    }

    if binding_resolver.module_to_info_map[&entry_module].is_external() {
      // execute
      Self::add_require(
        entry_module,
        None,
        None,
        &mut ConcatenationNameAllocator::default(),
        required.entry(current_chunk).or_default(),
      );
    }

    errors
  }

  #[allow(clippy::too_many_arguments)]
  fn link_imports_and_exports(
    &self,
    compilation: &Compilation,
    binding_resolver: &mut ConcatenationBindingResolver,
    link: &mut FxHashMap<ChunkUkey, ChunkLinkContext>,
    runtime_chunks_exporting_require_via_runtime_module: &FxHashSet<ChunkUkey>,
    needed_namespace_objects_by_ukey: &mut FxHashMap<ChunkUkey, IdentifierIndexSet>,
  ) -> (Vec<Diagnostic>, FxHashMap<ChunkUkey, ExportsContext>) {
    let mut errors = vec![];
    let module_graph = binding_resolver.context.module_graph;

    // Cache for resolve_re_export_star_from_unknown to avoid redundant
    // traversals of the same module's export * chains across entry modules.
    let mut re_export_star_cache: IdentifierMap<FxIndexSet<Either<Atom, ModuleIdentifier>>> =
      IdentifierMap::default();

    // we don't modify exports and imports in chunk_link directly unless,
    // we re-borrow data from the chunk_link many times to avoid borrow
    // checker issue, so put chunk_link.exports, chunk_link.imports and
    // chunk_link.required ahead.
    let mut exports = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .keys()
      .map(|chunk| (*chunk, Default::default()))
      .collect::<FxHashMap<ChunkUkey, ExportsContext>>();
    let mut imports = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .keys()
      .map(|chunk| (*chunk, Default::default()))
      .collect::<FxHashMap<ChunkUkey, IdentifierIndexMap<FxHashMap<Atom, Atom>>>>();

    // const symbol = __rspack_require(module);
    let mut required = FxHashMap::<ChunkUkey, IdentifierIndexMap<ExternalInterop>>::default();

    let graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let dynamic = self.all_dyn_targets.borrow();
    let mut readers = IdentifierMap::default();
    // link entry direct exports
    for (entry_name, entrypoint_ukey) in compilation.build_chunk_graph_artifact.entrypoints.iter() {
      let entrypoint = compilation
        .build_chunk_graph_artifact
        .chunk_group_by_ukey
        .expect_get(entrypoint_ukey);
      let entry_chunk_ukey = entrypoint.get_entrypoint_chunk();
      let needed_namespace = needed_namespace_objects_by_ukey
        .entry(entry_chunk_ukey)
        .or_default();

      let entry_imports = imports
        .get_mut(&entry_chunk_ukey)
        .unwrap_or_else(|| panic!("should set imports for chunk {entry_chunk_ukey:?}"));

      // the entry modules may be moved to other chunks, in that case, we should re-export the entry exports from
      // other chunks
      let entry_data = &compilation.entries[entry_name];
      let mut entries = FxIndexSet::default();

      for entry_module in entry_data
        .all_dependencies()
        .chain(compilation.global_entry.all_dependencies())
        .filter_map(|dep_id| module_graph.module_identifier_by_dependency_id(dep_id))
        .filter(|module| {
          compilation
            .code_generation_results
            .get_one(module)
            .get(&SourceType::JavaScript)
            .is_some()
        })
        .copied()
      {
        let entry_module_chunk = match Self::get_module_chunk(entry_module, compilation) {
          Ok(c) => c,
          Err(e) => {
            errors.push(e.into());
            continue;
          }
        };
        entry_imports.entry(entry_module).or_default();

        // NOTE: Similar hashbang and directives handling logic.
        // See rspack_plugin_rslib/src/plugin.rs render() for why this duplication is necessary.
        let hashbang = get_module_hashbang(module_graph, &entry_module);
        let directives = get_module_directives(module_graph, &entry_module);

        if let Some(hashbang) = &hashbang {
          let entry_chunk_link = link.get_mut_unwrap(&entry_chunk_ukey);
          entry_chunk_link.hashbang = Some(format!("{hashbang}\n"));
        }

        if let Some(directives) = directives {
          let entry_chunk_link = link.get_mut_unwrap(&entry_chunk_ukey);
          entry_chunk_link.directives = directives;
        }

        /*
        entry module sometimes are splitted to whatever chunk user needs,
        so the entry chunk maynot actually contains entry modules
         */
        entries.insert((entry_module, entry_module_chunk));
      }

      // Only publishers can own eager reads. Prefer an existing namespace in
      // the facade, but take property snapshots before the facade executes.
      let mut sources = EntrySources::default();
      let mut chunks = entries.iter().map(|e| e.1).collect::<FxIndexSet<_>>();
      let cache = &mut re_export_star_cache;
      let cross_chunk = chunks.len() > 1;
      if cross_chunk
        || entries.len() > 1
          && entries
            .iter()
            .any(|(m, _)| binding_resolver.module_to_info_map[m].is_external())
      {
        use ConcatenationBindingTarget as Target;
        use Either::{Left as Value, Right as Namespace};
        // Use the same slots for publishers and local reads, including raw namespaces.
        let interop_slot = |target| match target {
          Target::External(Some(UsedName::Normal(ids))) => Some(Value(ids.first().cloned())),
          Target::InteropDefault => Some(Value(None)),
          Target::InteropNamespace(k) => Some(Namespace(Some(std::mem::discriminant(&k)))),
          Target::Namespace => Some(Namespace(None)),
          _ => None,
        };
        let mut requests = Vec::new();
        let mut owners = FxHashMap::default();
        let strict_esm = |id: &ModuleIdentifier| {
          let m = module_graph.module_by_identifier(id).expect("known module");
          m.build_meta().strict_esm_module()
        };
        // Visit static requests in render order. A dependency executes before its importer.
        let mut seen = FxHashSet::default();
        let mut order = FxIndexSet::default();
        let mut stack: Vec<_> = chunks.iter().rev().map(|&c| (c, false)).collect();
        stack.push((entry_chunk_ukey, false));
        while let Some((chunk, exit)) = stack.pop() {
          if exit {
            order.insert(chunk);
          } else if seen.insert(chunk) {
            stack.push((chunk, true));
            for src in link[&chunk].request_order.iter().rev() {
              if let RawImportSource::Chunk(dep) = src {
                stack.push((*dep, false));
              }
            }
          }
        }
        let artifact = binding_resolver.context.exports_info_artifact;
        for &(module, chunk) in &entries {
          let strict = strict_esm(&module);
          let rank = order.get_index_of(&chunk).map(std::cmp::Reverse);
          let (names, _) =
            Self::collect_entry_exports(module, compilation, binding_resolver, false, cache);
          for name in &names {
            if self.skip_entry_export(name, chunk, entry_chunk_ukey) {
              continue;
            }
            let wrapped = Self::wrapped_namespace_target(binding_resolver, module, name);
            let factory = wrapped.is_some();
            let plan = if let Some(target) = wrapped {
              binding_resolver.resolve(&target, vec![].into(), strict)
            } else {
              binding_resolver.resolve(&module, vec![name.clone()].into(), strict)
            };
            if binding_resolver.module_to_info_map[&plan.info_id].is_external() {
              let Some(accessor) = interop_slot(plan.target) else {
                continue;
              };
              let kind = accessor.as_ref().right().copied();
              let observer = kind.and_then(|kind| {
                // Side-effect pruning can bypass the module that actually reads the namespace.
                let mut seen = SsoHashSet::default();
                std::iter::successors(Some((module, name.clone())), |(m, id)| {
                  let exports = artifact.get_exports_info_data(m);
                  let info = exports.get_export_info_without_mut_module_graph(id);
                  if *m == plan.info_id || !seen.insert(info.id()) {
                    return None;
                  }
                  let dep = info.get_max_target().values().next()?.dependency?;
                  let next = *module_graph.get_resolved_module(&dep)?;
                  let key = match module_graph.dependency_by_id(&dep).forward_id() {
                    rspack_core::ForwardId::Id(id) => id,
                    _ => id.clone(),
                  };
                  Some((next, key))
                })
                .find_map(|(m, id)| {
                  let chunk = *graph.try_get_module_chunks(&m)?.iter().next()?;
                  let data = compilation.code_generation_results.get_one(&m).data();
                  let scope = data.get::<CodeGenerationDataConcatenationScopeOutput>()?;
                  let uses = readers.entry(m).or_insert_with(|| {
                    let mut uses = FxHashSet::default();
                    let strict = strict_esm(&m);
                    for (target, refs) in scope.refs() {
                      for r in refs.values() {
                        let p = binding_resolver.resolve(target, r.ids.clone().into(), strict);
                        if let Some(Namespace(kind)) = interop_slot(p.target) {
                          uses.insert((p.info_id, kind));
                        }
                      }
                    }
                    uses
                  });
                  uses.contains(&(plan.info_id, kind)).then_some((chunk, id))
                })
              });
              // A wrapped re-export captures its import when the factory runs.
              // An existing hoisted reader in the facade already has a local binding.
              let observed = factory || observer.is_some();
              let priority = (
                observed,
                !factory && observed == (chunk == entry_chunk_ukey),
                rank,
              );
              let source = (
                priority,
                observer.unwrap_or_else(|| (chunk, name.clone())),
                factory.then_some(module),
              );
              let slot = (plan.info_id, accessor);
              // A factory can publish its own property, never a different alias.
              for alias in (!factory)
                .then_some(None)
                .into_iter()
                .chain(observed.then(|| Some(name.clone())))
              {
                let key = (slot.clone(), alias);
                let owner = owners.entry(key).or_insert_with(|| source.clone());
                if priority > owner.0 {
                  *owner = source.clone();
                }
              }
              requests.push((module, chunk, name.clone(), slot, factory));
            }
          }
        }
        let mut roots = entries.iter().map(|e| RawImportSource::Chunk(e.1));
        for (module, chunk, name, slot, factory) in requests {
          let alias = owners.get(&(slot.clone(), Some(name.clone())));
          let publisher = alias.and_then(|owner| owner.2);
          if factory || publisher.is_some() {
            if publisher != Some(module) {
              sources.insert((module, name), EntrySource::AlreadyPublished);
            }
            continue;
          }
          if !cross_chunk {
            continue;
          }
          let property = slot.1.is_left();
          let owner @ (_, (publisher, _), _) = &owners[&(slot, None)];
          // When forwarding turns a re-export into a bare import, keep the original entry order.
          if property && chunk != entry_chunk_ukey && chunk != *publisher {
            let facade = link.get_mut_unwrap(&entry_chunk_ukey);
            facade.request_order.extend(&mut roots);
          }
          let (_, source, _) = alias.unwrap_or(owner);
          chunks.insert(source.0);
          sources.insert(
            (module, name),
            EntrySource::Forward(source.0, source.1.clone()),
          );
        }
      }

      // Reserve import() names before forwarding, without reordering CommonJS reads.
      for &chunk in chunks.iter().filter(|&&c| !self.strict_export_chunk(c)) {
        // Native import() invokes a callable "then" even for non-hoisted callers.
        let ctx = exports.get_mut_unwrap(&chunk);
        if !ctx.dynamic_names.insert("then".into()) || dynamic.is_empty() {
          continue;
        }
        let modules = &link[&chunk].hoisted_modules;
        for &id in modules.iter().filter(|id| dynamic.contains(*id)) {
          if let Some(name) = self.dyn_import_ns_map.borrow().get(&id) {
            Self::add_chunk_export(chunk, name.clone(), name.clone(), &mut exports, false);
          } else {
            let names = Self::collect_entry_exports(id, compilation, binding_resolver, true, cache);
            exports.get_mut_unwrap(&chunk).dynamic_names.extend(names.0);
          }
        }
      }
      for (entry_module, entry_module_chunk) in entries {
        // Rslib cuts these stars out of the graph. Only forward those from this
        // entry module, since the same chunk may contain unrelated entries.
        if entry_module_chunk != entry_chunk_ukey
          && let Some(fragments) = compilation
            .code_generation_results
            .get_one(&entry_module)
            .data()
            .get::<CodeGenerationDataChunkInitFragments>()
        {
          for fragment in fragments.inner() {
            if Self::is_rslib_star_reexport_fragment(fragment.key())
              && let Ok(contents) = fragment.clone().contents(&mut ChunkRenderContext {})
              && let Some(RawImportSource::Source((request, _))) =
                Self::parse_external_request(&contents.start)
            {
              link
                .get_mut_unwrap(&entry_chunk_ukey)
                .facade_star_exports
                .push((entry_module_chunk, request));
            }
          }
        }

        errors.extend(self.link_entry_module_exports(
          entry_module,
          entry_module_chunk,
          entry_chunk_ukey,
          compilation,
          binding_resolver,
          &mut required,
          link,
          needed_namespace,
          &sources,
          &mut exports,
          false,
          false,
          &mut re_export_star_cache,
        ));
      }
    }

    // Async entrypoints such as workers don't expose library exports, but their
    // entry modules still need to execute when the entry chunk is loaded. The
    // normal startup runtime is disabled for ESM library output, so explicitly
    // execute entry modules that couldn't be scope hoisted.
    for entrypoint_ukey in &compilation.build_chunk_graph_artifact.async_entrypoints {
      let entrypoint = compilation
        .build_chunk_graph_artifact
        .chunk_group_by_ukey
        .expect_get(entrypoint_ukey);
      let entry_chunk_ukey = entrypoint.get_entrypoint_chunk();
      let entry_imports = imports
        .get_mut(&entry_chunk_ukey)
        .unwrap_or_else(|| panic!("should set imports for chunk {entry_chunk_ukey:?}"));

      for chunk_ukey in &entrypoint.chunks {
        for (entry_module, module_entrypoint_ukey) in compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_chunk_entry_modules_with_chunk_group_iterable(chunk_ukey)
        {
          if module_entrypoint_ukey != entrypoint_ukey {
            continue;
          }

          let code_generation_result = compilation.code_generation_results.get_one(entry_module);
          if code_generation_result
            .get(&SourceType::JavaScript)
            .is_none()
          {
            continue;
          }

          // Rslib removes entry hashbangs and directives from the module source
          // during parsing, so restore them at the top of the async entry chunk.
          let hashbang = get_module_hashbang(module_graph, entry_module);
          let directives = get_module_directives(module_graph, entry_module);

          if let Some(hashbang) = &hashbang {
            let entry_chunk_link = link.get_mut_unwrap(&entry_chunk_ukey);
            entry_chunk_link.hashbang = Some(format!("{hashbang}\n"));
          }

          if let Some(directives) = directives {
            let entry_chunk_link = link.get_mut_unwrap(&entry_chunk_ukey);
            entry_chunk_link.directives = directives;
          }

          entry_imports.entry(*entry_module).or_default();

          if binding_resolver.module_to_info_map[entry_module].is_external() {
            let require_info = Self::add_require(
              *entry_module,
              None,
              None,
              &mut ConcatenationNameAllocator::default(),
              required.entry(*chunk_ukey).or_default(),
            );
            require_info.set_entry_module_id |= code_generation_result
              .runtime_requirements()
              .contains(RuntimeGlobals::ENTRY_MODULE_ID);
          }
        }
      }
    }

    if let Some(root) = &self.preserve_modules {
      let preserve_entry_modules = compilation
        .entries
        .values()
        .flat_map(|entry| entry.all_dependencies())
        .chain(compilation.global_entry.all_dependencies())
        .filter_map(|dep_id| module_graph.module_identifier_by_dependency_id(dep_id))
        .copied()
        .collect::<FxHashSet<_>>();

      let mut preserve_modules = module_graph.modules_keys().copied().collect::<Vec<_>>();
      preserve_modules.sort_unstable();

      for module_id in preserve_modules {
        if preserve_entry_modules.contains(&module_id) {
          continue;
        }

        if compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_module_chunks(module_id)
          .is_empty()
          || compilation
            .code_generation_results
            .get_one(&module_id)
            .get(&SourceType::JavaScript)
            .is_none()
        {
          continue;
        }

        let Some(normal_module) = module_graph
          .module_by_identifier(&module_id)
          .expect("should have module")
          .downcast_ref::<NormalModule>()
        else {
          continue;
        };

        let Some(abs_path) = normal_module.resource_resolved_data().path() else {
          continue;
        };

        if !abs_path.starts_with(root) {
          continue;
        }

        let module_chunk = match Self::get_module_chunk(module_id, compilation) {
          Ok(c) => c,
          Err(e) => {
            errors.push(e.into());
            continue;
          }
        };

        let needed_namespace = needed_namespace_objects_by_ukey
          .entry(module_chunk)
          .or_default();
        let module_imports = imports
          .get_mut(&module_chunk)
          .unwrap_or_else(|| panic!("should set imports for chunk {module_chunk:?}"));
        module_imports.entry(module_id).or_default();

        errors.extend(self.link_entry_module_exports(
          module_id,
          module_chunk,
          module_chunk,
          compilation,
          binding_resolver,
          &mut required,
          link,
          needed_namespace,
          &EntrySources::default(),
          &mut exports,
          false,
          false,
          &mut re_export_star_cache,
        ));
      }
    }

    // Link dynamic import target exports.
    // Without facade chunks, exports go directly on the source chunk.
    // For multi-module chunks where exports may be renamed, we generate a namespace
    // object and record it in dyn_import_ns_map so that the dyn import template
    // can render `.then(m => m.<ns_name>)`.
    {
      let entry_chunk_ukey_set: FxHashSet<ChunkUkey> = compilation
        .build_chunk_graph_artifact
        .entrypoints
        .values()
        .map(|entrypoint_ukey| {
          compilation
            .build_chunk_graph_artifact
            .chunk_group_by_ukey
            .expect_get(entrypoint_ukey)
            .get_entrypoint_chunk()
        })
        .collect();

      let dyn_targets = {
        let all_dyn_targets = self.all_dyn_targets.borrow();
        let mut targets = all_dyn_targets.iter().copied().collect::<Vec<_>>();
        targets.sort_unstable();
        targets
      };

      for dyn_target in dyn_targets {
        // Skip orphan modules — they are not in any chunk (e.g. tree-shaken or worker entries)
        if compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_module_chunks(dyn_target)
          .is_empty()
        {
          continue;
        }
        let source_chunk = match Self::get_module_chunk(dyn_target, compilation) {
          Ok(c) => c,
          Err(e) => {
            errors.push(e.into());
            continue;
          }
        };
        if entry_chunk_ukey_set.contains(&source_chunk) {
          continue;
        }

        if compilation
          .code_generation_results
          .get_one(&dyn_target)
          .get(&SourceType::JavaScript)
          .is_none()
        {
          continue;
        }

        // No facade chunk — exports go directly on source_chunk
        let target_chunk = source_chunk;
        let is_strict = self.strict_export_chunk(target_chunk);
        let allow_rename = !is_strict;

        let needed_namespace = needed_namespace_objects_by_ukey
          .entry(target_chunk)
          .or_default();
        let target_imports = imports.entry(target_chunk).or_default();

        target_imports.entry(dyn_target).or_default();

        // Check if this module has a pre-assigned namespace name (set during optimize_chunks
        // for scope-hoisted modules in non-strict multi-module chunks).
        let ns_name = {
          let ns_map = self.dyn_import_ns_map.borrow();
          ns_map.get(&dyn_target).cloned()
        };

        if let Some(ns_name) = ns_name {
          // When a namespace object exists, consumers access this module via
          // `.then(m => m.<ns>)` — no need to export individual module exports.
          // Just export the namespace object itself.
          needed_namespace.insert(dyn_target);

          Self::add_chunk_export(target_chunk, ns_name.clone(), ns_name, &mut exports, false);
        } else {
          // No namespace object — export individual module exports directly on the chunk.
          errors.extend(self.link_entry_module_exports(
            dyn_target,
            source_chunk,
            target_chunk,
            compilation,
            binding_resolver,
            &mut required,
            link,
            needed_namespace,
            &EntrySources::default(),
            &mut exports,
            allow_rename,
            true,
            &mut re_export_star_cache,
          ));
        }
      }
    }

    // calculate exports based on imports
    for (chunk, chunk_link) in link.iter_mut() {
      let mut refs = FxIndexMap::default();
      let needed_namespace_objects = needed_namespace_objects_by_ukey.entry(*chunk).or_default();
      let chunk_imports = imports.entry(*chunk).or_default();
      let required = required.entry(*chunk).or_default();
      let runtime_chunk = Self::get_runtime_chunk(*chunk, compilation);

      // check if needs runtime
      for m in chunk_link
        .decl_modules
        .iter()
        .chain(chunk_link.hoisted_modules.iter())
      {
        let info = &binding_resolver.module_to_info_map[m];
        let runtime_requirements = info.get_runtime_requirements();
        if !runtime_requirements.is_empty() && runtime_chunk != *chunk {
          if compilation.runtime_template.render_mode() == RuntimeTemplateRenderMode::RspackExport {
            continue;
          }
          let runtime_template = compilation.runtime_template.create_chunk_code_template();
          let require_symbol: Atom = runtime_template.render_runtime_argument().into();
          if !runtime_chunks_exporting_require_via_runtime_module.contains(&runtime_chunk) {
            Self::add_chunk_export(
              runtime_chunk,
              require_symbol.clone(),
              require_symbol.clone(),
              &mut exports,
              true,
            );
          }
          chunk_link.raw_import_stmts.insert(
            RawImportSource::Chunk(runtime_chunk),
            ImportSpec {
              atoms: std::iter::once((require_symbol.clone(), require_symbol)).collect(),
              default_import: None,
              ns_import: None,
            },
          );
          break;
        }
      }

      // if one chunk has multiple modules that require the same
      // module, the first module require imported module, the
      // followings should not require the module again.
      //
      // ```js
      // const foo = __rspack_require('foo')
      // foo; // access foo
      // foo; // access foo again, but no require call
      // ```
      for m in &chunk_link.hoisted_modules {
        let module = module_graph
          .module_by_identifier(m)
          .expect("should have module");

        // make sure all side-effect modules are rendered
        // eg.
        // import './foo.cjs'
        // should be rendered as __rspack_require('./foo.cjs')
        for dep in module.get_dependencies() {
          let Some(conn) = module_graph.connection_by_dependency_id(dep.id()) else {
            continue;
          };

          let ref_module = *conn.module_identifier();
          let ref_in_same_chunk = compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .get_module_chunks(ref_module)
            .contains(chunk);

          // Fast path: for non-ESM imports to modules in the same chunk,
          // skip the expensive is_target_active check since chunk_imports
          // for same-chunk modules are unused.
          if !matches!(dep.dependency_type(), DependencyType::EsmImport) {
            if !ref_in_same_chunk
              && conn.is_target_active(
                module_graph,
                None,
                binding_resolver.context.module_graph_cache,
                &compilation
                  .build_module_graph_artifact
                  .side_effects_state_artifact,
                binding_resolver.context.exports_info_artifact,
              )
            {
              chunk_imports.entry(ref_module).or_default();
            }
            continue;
          }

          if !conn.is_target_active(
            module_graph,
            None,
            binding_resolver.context.module_graph_cache,
            &compilation
              .build_module_graph_artifact
              .side_effects_state_artifact,
            binding_resolver.context.exports_info_artifact,
          ) {
            continue;
          }

          let outgoing_module_info = &binding_resolver.module_to_info_map[conn.module_identifier()];

          //ensure chunk
          chunk_imports.entry(ref_module).or_default();

          if outgoing_module_info.is_external() {
            if ChunkGraph::get_module_id(&compilation.module_ids_artifact, ref_module).is_none() {
              // if module don't contains id, it no need to be required
              // it's a hack for css-extract's css module
              continue;
            }

            Self::add_require(
              ref_module,
              Some(*m),
              /*
              do not specify the symbol now, if it really needs to be used, it will be
              modified later by get_binding
              */
              None,
              &mut chunk_link.name_allocator,
              required,
            );
          }
        }

        let concatenation_scope_output = compilation
          .code_generation_results
          .get(m, None)
          .data()
          .get::<CodeGenerationDataConcatenationScopeOutput>()
          .expect("should have concatenation scope output for scope hoisted module");

        for (ref_module, all_refs) in concatenation_scope_output.refs() {
          // import all atoms from ref_module
          for (ref_string, options) in all_refs.iter() {
            if refs.contains_key(ref_string) {
              continue;
            }

            let Some(binding) = self.get_binding(
              Some(*m),
              binding_resolver,
              ref_module,
              options.ids.clone(),
              needed_namespace_objects,
              options.call,
              !options.direct_import || options.this_free,
              module.build_meta().strict_esm_module(),
              options.asi_safe,
              required,
              &mut chunk_link.name_allocator,
            ) else {
              continue;
            };

            refs.insert(
              ref_string
                .strip_suffix("._")
                .expect("should have prefix: '._'")
                .to_string(),
              binding,
            );
          }
        }
      }

      // deconflict imported symbol and required symbols
      // if symbol is from outside, we should deconflict them,
      // because we've only deconflicted local symbols before
      let mut ref_by_symbol =
        FxIndexMap::<(Atom, ModuleIdentifier), Vec<(String, SymbolRef)>>::default();
      let mut inline_refs = FxHashMap::<String, Ref>::default();

      refs
        .into_iter()
        .filter_map(|(ref_string, binding_ref)| match binding_ref {
          Ref::Symbol(symbol_ref) => Some((ref_string, symbol_ref)),
          Ref::Inline(inlined_string) => {
            inline_refs.insert(ref_string, Ref::Inline(inlined_string));
            None
          }
        })
        .for_each(|(ref_string, symbol_ref)| {
          ref_by_symbol
            .entry((symbol_ref.symbol.clone(), symbol_ref.module))
            .or_default()
            .push((ref_string, symbol_ref));
        });

      let mut refs = inline_refs;
      let name_allocator = &mut chunk_link.name_allocator;

      for ((symbol, m), mut all_refs) in ref_by_symbol {
        let ref_chunk = match Self::get_module_chunk(m, compilation) {
          Ok(c) => c,
          Err(e) => {
            errors.push(e.into());
            continue;
          }
        };
        let info = &binding_resolver.module_to_info_map[&m];
        let from_external = matches!(info, ModuleInfo::External(_));
        let needs_import_chunk = ref_chunk != *chunk;

        if needs_import_chunk {
          // ensure we import this chunk
          chunk_imports.entry(m).or_default();
        }

        if needs_import_chunk && !from_external {
          let (orig_symbol, local_symbol) = if name_allocator.contains(&symbol) {
            let new_symbol =
              name_allocator.find_new_name(&symbol, binding_resolver.context.module_identifier(&m));

            for (_, cur_ref) in &mut all_refs {
              cur_ref.symbol = new_symbol.clone();
            }

            (symbol.clone(), new_symbol)
          } else {
            name_allocator.insert(symbol.clone());
            (symbol.clone(), symbol.clone())
          };

          // ref_chunk should ensure exporting the symbol
          let exported = Self::add_chunk_export(
            ref_chunk,
            orig_symbol.clone(),
            orig_symbol,
            &mut exports,
            false,
          )
          .expect("no strict export should always success");

          // import symbol from that chunk
          chunk_imports
            .entry(m)
            .or_default()
            .insert(exported, local_symbol);
        }

        for (ref_str, cur_ref) in all_refs {
          refs.insert(ref_str, Ref::Symbol(cur_ref));
        }
      }

      chunk_link.refs = refs;

      // ensure imports external module
      for m in &chunk_link.decl_modules {
        let module = module_graph
          .module_by_identifier(m)
          .expect("should have module");
        for dep_id in module.get_dependency_ids() {
          let Some(conn) = module_graph.connection_by_dependency_id(dep_id) else {
            continue;
          };

          if !conn.is_target_active(
            module_graph,
            None,
            binding_resolver.context.module_graph_cache,
            &compilation
              .build_module_graph_artifact
              .side_effects_state_artifact,
            binding_resolver.context.exports_info_artifact,
          ) {
            continue;
          }

          let ref_module = conn.module_identifier();
          chunk_imports.entry(*ref_module).or_default();
        }
      }
    }

    /*
    optimize code style

    for example:

    ```js
    import 'external module'
    export * from 'external module'

    import { a } from 'external module'
    export { a }
    ```
    change to
    ```js
    export * from 'external module'

    export { a } from 'external module'
    ```
    */
    for chunk_link in link.values_mut() {
      let all_chunk_used_symbols = chunk_link
        .refs
        .values()
        .filter_map(|symbol_ref| {
          if let Ref::Symbol(symbol_ref) = symbol_ref {
            Some(&symbol_ref.symbol)
          } else {
            None
          }
        })
        .collect::<FxHashSet<_>>();

      let all_chunk_exported_symbols = &exports[&chunk_link.chunk].exports;

      for (source, _) in &chunk_link.raw_star_exports {
        let key = (source.clone(), None);
        if let Some(import_spec) = chunk_link
          .raw_import_stmts
          .get(&RawImportSource::Source(key.clone()))
          && import_spec.atoms.is_empty()
          && import_spec.default_import.is_none()
          && import_spec.ns_import.is_none()
        {
          chunk_link
            .raw_import_stmts
            .shift_remove(&RawImportSource::Source(key));
        }
      }

      let mut removed_import_stmts = vec![];
      for (key, specifiers) in &chunk_link.raw_import_stmts {
        let RawImportSource::Source(key) = key else {
          continue;
        };

        if specifiers.atoms.is_empty() && specifiers.default_import.is_none() {
          // import 'externals'
          continue;
        }

        if key.1.is_some() {
          // TODO: optimize import attributes
          continue;
        }

        let locals = specifiers
          .atoms
          .iter()
          .map(|(imported, atom)| (atom.clone(), imported.clone()))
          .chain(
            specifiers
              .default_import
              .as_ref()
              .map(|atom| (atom.clone(), JS_DEFAULT_KEYWORD.clone())),
          )
          .collect::<Vec<_>>();

        // check if all atoms are not used, and only used for export
        if locals.iter().all(|(local, _)| {
          // not accessed but exported
          !all_chunk_used_symbols.contains(local) && all_chunk_exported_symbols.contains_key(local)
        }) {
          // remove the import statement
          removed_import_stmts.push((key.clone(), locals));
        }
      }

      for (key, locals) in removed_import_stmts {
        chunk_link
          .raw_import_stmts
          .shift_remove(&RawImportSource::Source(key.clone()));

        // change it from normal export to re-export
        for (local, imported) in locals {
          let chunk_exports = exports
            .get_mut(&chunk_link.chunk)
            .expect("should have exports");

          // remove local from exported names
          let Some(export_names) = chunk_exports.exports.remove(&local) else {
            continue;
          };

          // add local to re-export
          for export_name in export_names {
            Self::add_re_export_from_request(
              chunk_link.chunk,
              key.0.clone(),
              imported.clone(),
              export_name,
              &mut exports,
            );
          }
        }
      }
    }

    // put result into chunk_link context
    for (chunk, imports) in imports {
      link.get_mut(&chunk).expect("should have chunk").imports = imports;
    }
    for (chunk, required) in required {
      link.get_mut(&chunk).expect("should have chunk").required = required;
    }

    (errors, exports)
  }

  // the final name is the exact symbol in ref chunk
  #[allow(clippy::too_many_arguments)]
  fn get_binding(
    &self,
    from: Option<ModuleIdentifier>,
    binding_resolver: &mut ConcatenationBindingResolver,
    info_id: &ModuleIdentifier,
    export_name: Vec<Atom>,
    needed_namespace_objects: &mut IdentifierIndexSet,
    as_call: bool,
    call_context: bool,
    strict_esm_module: bool,
    asi_safe: Option<bool>,
    required: &mut IdentifierIndexMap<ExternalInterop>,
    name_allocator: &mut ConcatenationNameAllocator,
  ) -> Option<Ref> {
    let ConcatenationBindingPlan {
      info_id,
      export_name,
      target,
      ..
    } = binding_resolver.resolve(info_id, export_name.into(), strict_esm_module);
    let export_name = export_name.into_owned();
    let module_to_info_map = &mut *binding_resolver.module_to_info_map;

    let export_ref =
      |export: rspack_core::ConcatenatedExport, local: Option<&Atom>, ids: &[Atom]| {
        let is_binding = matches!(export, rspack_core::ConcatenatedExport::Binding(_));
        let mut binding = SymbolRef::new(
          info_id,
          local.cloned().unwrap_or_else(|| export.into_symbol()),
          ids,
          Arc::new(move |binding| normal_render(binding, as_call, call_context, asi_safe)),
        );
        // A raw expression has no local identifier to put in an export list.
        if local.is_none() && !is_binding {
          return Ref::Inline(binding.render());
        }
        binding.is_live_binding = is_binding && ids.is_empty();
        Ref::Symbol(binding)
      };

    let namespace_ref = |info: &rspack_core::ConcatenatedModuleInfo,
                         mut ids: rspack_core::UsedNamePath| {
      let mut symbol = info
        .namespace_object_name
        .as_ref()
        .expect("should have namespace name");
      // Import the namespace itself across chunks. Read its selected path on
      // each use so reassignment by the external module remains observable.
      if let Some((namespace, path)) =
        Self::selected_external(info, binding_resolver.context.module_graph)
      {
        symbol = namespace;
        ids.insert_many(0, path.iter().map(|key| Atom::from(key.as_str())));
      }
      Ref::Symbol(SymbolRef::new(
        info.module,
        symbol.clone(),
        ids,
        Arc::new(move |binding| normal_render(binding, as_call, call_context, asi_safe)),
      ))
    };

    match target {
      ConcatenationBindingTarget::InteropNamespace(kind) => {
        let info = &mut module_to_info_map[&info_id];
        let symbol = match kind {
          ConcatenationInterop::Namespace => {
            info.set_interop_namespace_object_used(true);
            match info {
              ModuleInfo::External(info) => Self::add_require(
                info_id,
                from,
                Some(info.name.clone().expect("should have name")),
                name_allocator,
                required,
              )
              .namespace(name_allocator),
              ModuleInfo::Concatenated(info) => info
                .interop_namespace_object_name
                .clone()
                .expect("should already set interop namespace"),
            }
          }
          ConcatenationInterop::Namespace2 => {
            info.set_interop_namespace_object2_used(true);
            match info {
              ModuleInfo::External(info) => Self::add_require(
                info_id,
                from,
                Some(info.name.clone().expect("should have name")),
                name_allocator,
                required,
              )
              .namespace2(name_allocator),
              ModuleInfo::Concatenated(info) => info
                .interop_namespace_object2_name
                .clone()
                .expect("should already set interop namespace"),
            }
          }
        };

        Some(Ref::Symbol(SymbolRef::new(
          info_id,
          symbol,
          export_name,
          Arc::new(|binding| binding.symbol.to_string()),
        )))
      }
      ConcatenationBindingTarget::InteropDefault => {
        let info = &mut module_to_info_map[&info_id];
        info.set_interop_default_access_used(true);
        let live = matches!(info, ModuleInfo::Concatenated(info)
          if Self::selected_external(info, binding_resolver.context.module_graph).is_some());
        let symbol = match info {
          ModuleInfo::External(info) => Self::add_require(
            info_id,
            from,
            Some(info.name.clone().expect("should have name")),
            name_allocator,
            required,
          )
          .default_access(name_allocator),
          ModuleInfo::Concatenated(info) => info
            .interop_default_access_name
            .clone()
            .expect("should already set interop namespace"),
        };

        Some(Ref::Symbol(SymbolRef::new(
          info_id,
          symbol,
          export_name,
          Arc::new(move |binding| {
            let default_access_name = &binding.symbol;
            let default_export = if as_call || (live && asi_safe.is_none()) {
              format!("{default_access_name}()")
            } else if let Some(true) = asi_safe {
              format!("({default_access_name}())")
            } else if let Some(false) = asi_safe {
              format!(";({default_access_name}())")
            } else {
              format!("{default_access_name}.a")
            };

            let exports = format!("{default_export}{}", property_access(&binding.ids, 0));

            if !binding.ids.is_empty() && as_call && !call_context {
              return if asi_safe.unwrap_or_default() {
                format!("(0,{exports})")
              } else if let Some(_asi_safe) = asi_safe {
                format!(";(0,{exports})")
              } else {
                format!("/*#__PURE__*/Object({exports})")
              };
            }

            exports
          }),
        )))
      }
      ConcatenationBindingTarget::EsModule(_) => Some(es_module_binding()),
      ConcatenationBindingTarget::UnsupportedDefaultImport => Some(Ref::Inline(
        "/* non-default import from default-exporting module */undefined".into(),
      )),
      ConcatenationBindingTarget::Namespace => match module_to_info_map.get_mut_unwrap(&info_id) {
        ModuleInfo::Concatenated(info) => {
          needed_namespace_objects.insert(info.module);
          Some(namespace_ref(info, export_name.into()))
        }
        ModuleInfo::External(info) => Some(Ref::Symbol(SymbolRef::new(
          info.module,
          Self::add_require(
            info_id,
            from,
            Some(info.name.clone().expect("should have symbol")),
            name_allocator,
            required,
          )
          .raw_exports(),
          export_name,
          Arc::new(move |binding| normal_render(binding, as_call, call_context, asi_safe)),
        ))),
      },
      ConcatenationBindingTarget::Circular => Some(Ref::Inline(
        "/* circular reexport */ Object(function x() { x() }())".into(),
      )),
      ConcatenationBindingTarget::Direct { symbol, used_name } => match used_name {
        Some(UsedName::Normal(used_name)) => {
          let info = module_to_info_map[&info_id].as_concatenated();
          let local = info
            .get_internal_name(symbol.symbol())
            .unwrap_or_else(|| panic!("should set internal name for {symbol:?}"));
          Some(export_ref(symbol, Some(local), &used_name[1..]))
        }
        Some(UsedName::Inlined(inlined)) => Some(render_inlined(
          inlined.render(&to_normal_comment(&format!(
            "inlined export {}",
            property_access(&export_name, 0)
          ))),
          asi_safe,
        )),
        None => Some(Ref::Inline("/* unused export */ undefined".into())),
      },
      // Import deconfliction has already assigned the final name here.
      ConcatenationBindingTarget::Raw(symbol) => Some(export_ref(symbol, None, &export_name[1..])),
      ConcatenationBindingTarget::Inlined(used_name) => {
        let UsedName::Inlined(inlined) = used_name else {
          unreachable!("inlined binding plan should contain an inlined used name")
        };
        Some(render_inlined(
          inlined.inlined_value().render(&to_normal_comment(&format!(
            "inlined export {}",
            property_access(&export_name, 0)
          ))),
          asi_safe,
        ))
      }
      ConcatenationBindingTarget::NamespaceExport(used_name) => {
        let info = module_to_info_map[&info_id].as_concatenated();
        Some(match used_name {
          UsedName::Normal(used_name) => namespace_ref(info, used_name),
          UsedName::Inlined(inlined) => render_inlined(inlined.render(""), asi_safe),
        })
      }
      ConcatenationBindingTarget::Missing(used_name) => {
        if let Some(UsedName::Inlined(inlined)) = used_name {
          Some(render_inlined(
            inlined.render(&to_normal_comment(&format!(
              "inlined export {}",
              property_access(&export_name, 0)
            ))),
            asi_safe,
          ))
        } else {
          None
        }
      }
      ConcatenationBindingTarget::External(used_name) => {
        let info = module_to_info_map[&info_id].as_external();
        Some(match used_name {
          Some(UsedName::Normal(used_name)) => Ref::Symbol(SymbolRef::new(
            info_id,
            Self::add_require(
              info_id,
              from,
              Some(info.name.clone().expect("should have symbol")),
              name_allocator,
              required,
            )
            .raw_exports(),
            used_name,
            Arc::new(move |binding| normal_render(binding, as_call, call_context, asi_safe)),
          )),
          Some(UsedName::Inlined(inlined)) => render_inlined(
            inlined.render(&to_normal_comment(&format!(
              "inlined export {}",
              property_access(&export_name, 0)
            ))),
            asi_safe,
          ),
          None => Ref::Inline("/* unused export */ undefined".into()),
        })
      }
    }
  }
}

fn render_inlined(rendered: String, asi_safe: Option<bool>) -> Ref {
  if asi_safe == Some(false) && rendered.starts_with('(') {
    Ref::Inline(format!(";{rendered}"))
  } else {
    Ref::Inline(rendered)
  }
}

fn es_module_binding() -> Ref {
  Ref::Inline("/* __esModule */true".into())
}

fn normal_render(
  binding: &SymbolRef,
  as_call: bool,
  call_context: bool,
  asi_safe: Option<bool>,
) -> String {
  let ids = &binding.ids;
  let reference = format!("{}{}", binding.symbol.as_ref(), property_access(ids, 0));

  if !ids.is_empty() && as_call && !call_context {
    return if asi_safe.unwrap_or_default() {
      format!("(0,{reference})")
    } else if let Some(_asi_safe) = asi_safe {
      format!(";(0,{reference})")
    } else {
      format!("/*#__PURE__*/Object({reference})")
    };
  }

  reference
}

#[cfg(test)]
mod tests {
  use rspack_collections::SsoHashSet;
  use rspack_core::{
    ChunkInitFragments, ChunkUkey, ConcatenationNameAllocator, InitFragmentKey, ModuleIdentifier,
  };
  use rspack_intern::Atom;
  use rspack_util::fx_hash::{FxHashMap, FxHashSet};

  use crate::{EsmLibraryPlugin, chunk_link::RawImportSource};

  #[test]
  fn get_module_chunk_empty_chunks_returns_error() {
    let m = ModuleIdentifier::from("test_module");
    let chunks = SsoHashSet::default();
    let result = EsmLibraryPlugin::validate_single_chunk(m, &chunks);
    assert!(result.is_err());
    let err_msg = result.unwrap_err().to_string();
    assert!(
      err_msg.contains("not in any chunk"),
      "expected 'not in any chunk', got: {err_msg}"
    );
  }

  #[test]
  fn get_module_chunk_multiple_chunks_returns_error() {
    let m = ModuleIdentifier::from("test_module");
    let mut chunks = SsoHashSet::default();
    chunks.insert(ChunkUkey::new());
    chunks.insert(ChunkUkey::new());
    let result = EsmLibraryPlugin::validate_single_chunk(m, &chunks);
    assert!(result.is_err());
    let err_msg = result.unwrap_err().to_string();
    assert!(
      err_msg.contains("in multiple chunks"),
      "expected 'in multiple chunks', got: {err_msg}"
    );
  }

  #[test]
  fn get_module_chunk_single_chunk_returns_ok() {
    let m = ModuleIdentifier::from("test_module");
    let expected_chunk = ChunkUkey::new();
    let mut chunks = SsoHashSet::default();
    chunks.insert(expected_chunk);
    let result = EsmLibraryPlugin::validate_single_chunk(m, &chunks);
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), expected_chunk);
  }

  #[test]
  fn module_external_namespace_init_fragment_keeps_first_rendered_local() {
    let first_namespace_import = Atom::from("__rspack_external_0");
    let second_namespace_import = Atom::from("__rspack_external_1");
    let init_fragments: ChunkInitFragments = vec![
      Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_1 from \"../compiled/webpack-sources/index.js\";\n".into(),
        rspack_core::InitFragmentStage::StageESMImports,
        1,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      )),
      Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_0 from \"../compiled/webpack-sources/index.js\";\n".into(),
        rspack_core::InitFragmentStage::StageESMImports,
        0,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      )),
    ];
    let mut chunk_used_names = FxHashSet::default();
    let mut namespace_imports = FxHashMap::default();

    EsmLibraryPlugin::reserve_module_external_namespace_import_locals(
      &init_fragments,
      &mut chunk_used_names,
      Some(&mut namespace_imports),
    );

    assert_eq!(chunk_used_names.len(), 1);
    assert!(chunk_used_names.contains(&first_namespace_import));
    assert!(!chunk_used_names.contains(&second_namespace_import));
    assert_eq!(
      namespace_imports.get(&RawImportSource::Source((
        "../compiled/webpack-sources/index.js".into(),
        None,
      ))),
      Some(&first_namespace_import)
    );
  }

  #[test]
  fn module_external_namespace_init_fragment_prefers_decl_before_hoisted() {
    let decl_namespace_import = Atom::from("__rspack_external_decl");
    let hoisted_namespace_import = Atom::from("__rspack_external_hoisted");
    let decl_init_fragments: ChunkInitFragments =
      vec![Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_decl from \"../compiled/webpack-sources/index.js\";\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        0,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      ))];
    let hoisted_init_fragments: ChunkInitFragments =
      vec![Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_hoisted from \"../compiled/webpack-sources/index.js\";\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        0,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      ))];
    let mut chunk_used_names = FxHashSet::default();
    let mut namespace_imports = FxHashMap::default();

    EsmLibraryPlugin::reserve_module_external_namespace_import_locals(
      &decl_init_fragments,
      &mut chunk_used_names,
      Some(&mut namespace_imports),
    );
    EsmLibraryPlugin::reserve_module_external_namespace_import_locals(
      &hoisted_init_fragments,
      &mut chunk_used_names,
      Some(&mut namespace_imports),
    );

    assert_eq!(chunk_used_names.len(), 1);
    assert!(chunk_used_names.contains(&decl_namespace_import));
    assert!(!chunk_used_names.contains(&hoisted_namespace_import));
    assert_eq!(
      namespace_imports.get(&RawImportSource::Source((
        "../compiled/webpack-sources/index.js".into(),
        None,
      ))),
      Some(&decl_namespace_import)
    );
  }

  #[test]
  fn module_external_namespace_init_fragment_prefers_global_render_order() {
    let chunk_namespace_import = Atom::from("__rspack_external_chunk");
    let decl_namespace_import = Atom::from("__rspack_external_decl");
    let hoisted_namespace_import = Atom::from("__rspack_external_hoisted");
    let chunk_init_fragments: ChunkInitFragments =
      vec![Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_chunk from \"../compiled/webpack-sources/index.js\";\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        -1,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      ))];
    let decl_init_fragments: ChunkInitFragments =
      vec![Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_decl from \"../compiled/webpack-sources/index.js\";\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        1,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      ))];
    let hoisted_init_fragments: ChunkInitFragments =
      vec![Box::new(rspack_core::NormalInitFragment::new(
        "import * as __rspack_external_hoisted from \"../compiled/webpack-sources/index.js\";\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        0,
        InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
        None,
      ))];
    let mut chunk_used_names = FxHashSet::default();
    let mut namespace_imports = FxHashMap::default();

    EsmLibraryPlugin::reserve_module_external_namespace_import_locals_in_render_order(
      [
        &chunk_init_fragments,
        &decl_init_fragments,
        &hoisted_init_fragments,
      ],
      &mut chunk_used_names,
      Some(&mut namespace_imports),
    );

    assert_eq!(chunk_used_names.len(), 1);
    assert!(chunk_used_names.contains(&chunk_namespace_import));
    assert!(!chunk_used_names.contains(&decl_namespace_import));
    assert!(!chunk_used_names.contains(&hoisted_namespace_import));
    assert_eq!(
      namespace_imports.get(&RawImportSource::Source((
        "../compiled/webpack-sources/index.js".into(),
        None,
      ))),
      Some(&chunk_namespace_import)
    );
  }

  #[test]
  fn module_external_namespace_init_fragment_claims_chunk_top_level_name() {
    let module = ModuleIdentifier::from("test_module");
    let namespace_import = Atom::from("index_js_namespaceObject");
    let init_fragments: ChunkInitFragments = vec![Box::new(rspack_core::NormalInitFragment::new(
      "import * as index_js_namespaceObject from \"../compiled/webpack-sources/index.js\";\n"
        .into(),
      rspack_core::InitFragmentStage::StageESMImports,
      0,
      InitFragmentKey::ModuleExternal("../compiled/webpack-sources/index.js".into()),
      None,
    ))];
    let mut reserved_names = FxHashSet::default();
    let mut namespace_imports = FxHashMap::default();
    let mut required = Default::default();

    EsmLibraryPlugin::reserve_module_external_namespace_import_locals(
      &init_fragments,
      &mut reserved_names,
      Some(&mut namespace_imports),
    );
    let mut chunk_used_names = ConcatenationNameAllocator::new(reserved_names);

    let required_info = EsmLibraryPlugin::add_require(
      module,
      None,
      Some(namespace_import.clone()),
      &mut chunk_used_names,
      &mut required,
    );
    let required_symbol = required_info
      .required_symbol
      .as_ref()
      .expect("should allocate required symbol");

    assert_eq!(required_symbol.as_ref(), "index_js_namespaceObject_0");
    assert!(chunk_used_names.contains(&namespace_import));
    assert_eq!(
      namespace_imports.get(&RawImportSource::Source((
        "../compiled/webpack-sources/index.js".into(),
        None,
      ))),
      Some(&namespace_import)
    );
  }

  #[test]
  fn module_external_non_namespace_init_fragment_does_not_claim_chunk_top_level_name() {
    let init_fragments: ChunkInitFragments = vec![Box::new(rspack_core::NormalInitFragment::new(
      "import { createRequire as __rspack_createRequire } from \"node:module\";\nconst __rspack_createRequire_require = __rspack_createRequire(import.meta.url);\n"
        .into(),
      rspack_core::InitFragmentStage::StageESMImports,
      0,
      InitFragmentKey::ModuleExternal("node-commonjs".into()),
      None,
    ))];
    let mut chunk_used_names = FxHashSet::default();

    EsmLibraryPlugin::reserve_module_external_namespace_import_locals(
      &init_fragments,
      &mut chunk_used_names,
      None,
    );

    assert!(chunk_used_names.is_empty());
  }

  #[test]
  fn import_init_fragments_claim_top_level_decls() {
    let fragment = rspack_core::NormalInitFragment::new(
      "import { createRequire as __rspack_createRequire } from \"node:module\";\nconst __rspack_createRequire_require = __rspack_createRequire(import.meta.url);\n"
        .into(),
      rspack_core::InitFragmentStage::StageESMImports,
      0,
      InitFragmentKey::ModuleExternal("node-commonjs".into()),
      None,
    )
    .with_top_level_decl_symbols(vec![
      "__rspack_createRequire".into(),
      "__rspack_createRequire_require".into(),
    ]);
    let init_fragments: ChunkInitFragments = vec![
      Box::new(fragment),
      Box::new(rspack_core::ExternalModuleInitFragment::new(
        "node:url".into(),
        vec![("fileURLToPath".into(), "__rspack_fileURLToPath".into())],
        Some("url".into()),
        rspack_core::InitFragmentStage::StageConstants,
        0,
      )),
      Box::new(rspack_core::ExternalModuleInitFragment::new(
        "node:url".into(),
        vec![("pathToFileURL".into(), "__rspack_pathToFileURL".into())],
        Some("url".into()),
        rspack_core::InitFragmentStage::StageConstants,
        0,
      )),
    ];
    let mut chunk_used_names = FxHashSet::default();

    EsmLibraryPlugin::reserve_init_fragment_top_level_decls(&init_fragments, &mut chunk_used_names);

    assert!(chunk_used_names.contains(&Atom::from("__rspack_createRequire")));
    assert!(chunk_used_names.contains(&Atom::from("__rspack_createRequire_require")));
    assert!(chunk_used_names.contains(&Atom::from("__rspack_fileURLToPath")));
    assert!(chunk_used_names.contains(&Atom::from("__rspack_pathToFileURL")));
    assert!(chunk_used_names.contains(&Atom::from("url")));
  }

  #[test]
  fn module_external_top_level_decls_keep_first_rendered_fragment() {
    let init_fragments: ChunkInitFragments = vec![
      Box::new(rspack_core::NormalInitFragment::new(
        "import { createRequire as __rspack_createRequire_1 } from \"node:module\";\nconst __rspack_createRequire_require_1 = __rspack_createRequire_1(import.meta.url);\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        1,
        InitFragmentKey::ModuleExternal("node-commonjs".into()),
        None,
      )
      .with_top_level_decl_symbols(vec![
        "__rspack_createRequire_1".into(),
        "__rspack_createRequire_require_1".into(),
      ])),
      Box::new(rspack_core::NormalInitFragment::new(
        "import { createRequire as __rspack_createRequire_0 } from \"node:module\";\nconst __rspack_createRequire_require_0 = __rspack_createRequire_0(import.meta.url);\n"
          .into(),
        rspack_core::InitFragmentStage::StageESMImports,
        0,
        InitFragmentKey::ModuleExternal("node-commonjs".into()),
        None,
      )
      .with_top_level_decl_symbols(vec![
        "__rspack_createRequire_0".into(),
        "__rspack_createRequire_require_0".into(),
      ])),
    ];
    let mut chunk_used_names = FxHashSet::default();

    EsmLibraryPlugin::reserve_init_fragment_top_level_decls(&init_fragments, &mut chunk_used_names);

    assert!(chunk_used_names.contains(&Atom::from("__rspack_createRequire_0")));
    assert!(chunk_used_names.contains(&Atom::from("__rspack_createRequire_require_0")));
    assert!(!chunk_used_names.contains(&Atom::from("__rspack_createRequire_1")));
    assert!(!chunk_used_names.contains(&Atom::from("__rspack_createRequire_require_1")));
  }

  #[test]
  fn module_external_var_init_fragment_claims_top_level_decl() {
    let init_fragments: ChunkInitFragments = vec![Box::new(
      rspack_core::NormalInitFragment::new(
        "/* provided dependency */ var provided_identifier = __webpack_require__(\"./dep\");\n"
          .into(),
        rspack_core::InitFragmentStage::StageProvides,
        1,
        InitFragmentKey::ModuleExternal("provided provided_identifier".into()),
        None,
      )
      .with_top_level_decl_symbols(vec!["provided_identifier".into()]),
    )];
    let mut chunk_used_names = FxHashSet::default();

    EsmLibraryPlugin::reserve_init_fragment_top_level_decls(&init_fragments, &mut chunk_used_names);

    assert!(chunk_used_names.contains(&Atom::from("provided_identifier")));
  }

  #[test]
  fn external_candidate_name_does_not_claim_chunk_top_level_name() {
    let module = ModuleIdentifier::from("test_module");
    let mut candidate_used_names = ConcatenationNameAllocator::default();
    let mut chunk_used_names = ConcatenationNameAllocator::default();
    let mut required = Default::default();
    let candidate = EsmLibraryPlugin::assign_external_candidate_name(
      &[Atom::from("lib")],
      &mut candidate_used_names,
    );

    assert_eq!(candidate.as_ref(), "lib");
    assert!(candidate_used_names.contains(&candidate));
    assert!(!chunk_used_names.contains(&candidate));

    let required_info = EsmLibraryPlugin::add_require(
      module,
      None,
      Some(candidate.clone()),
      &mut chunk_used_names,
      &mut required,
    );

    assert_eq!(
      required_info
        .required_symbol
        .as_ref()
        .expect("should keep candidate"),
      &candidate
    );
    assert!(chunk_used_names.contains(&candidate));
  }
}
