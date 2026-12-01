mod runtime_mode;

use std::{borrow::Cow, sync::Arc};

use rspack_collections::IdentifierIndexSet;
use rspack_core::{
  AssetInfo, Chunk, ChunkGraph, ChunkGroup, ChunkRenderContext, ChunkUkey,
  CodeGenerationDataPreservedAssetImport, Compilation, ConcatenatedModuleInfo, InitFragment,
  ModuleIdentifier, PathData, PathInfo, RuntimeCodeTemplate, RuntimeGlobals, RuntimeVariable,
  SourceType, export_name, get_js_chunk_filename_template, get_undo_path, render_init_fragments,
  rspack_sources::{BoxSource, ConcatSource, RawStringSource, ReplaceSource, Source, SourceExt},
};
use rspack_error::Result;
use rspack_intern::Atom;
use rspack_plugin_javascript::{
  JsPlugin, RenderSource,
  runtime::{AUTO_PUBLIC_PATH_MATCHER, render_module, render_runtime_modules},
  url_plugin::replace_static_url_placeholders,
};
use rspack_util::{
  SpanExt,
  fx_hash::{FxHashMap, FxHashSet, FxIndexMap, FxIndexSet},
};

use self::runtime_mode::{RuntimeImportRenderContext, RuntimeRenderContext, renderer_for};
use crate::{
  chunk_link::{ChunkLinkContext, RawImportSource, ReExportFrom, Ref},
  plugin::RSPACK_ESM_RUNTIME_CHUNK,
};

/// Returns `true` when the module produces only CSS output (native CSS via
/// `experiments.css` or the synthetic `CssModule` from `CssExtractRspackPlugin`).
/// These modules have no JS factory and must be skipped in the ESM render paths
/// that emit `__rspack_require` / cross-chunk `import` placeholders.
///
/// This deliberately checks for CSS source types rather than `!JavaScript` so
/// that other non-JS module kinds (e.g. `RemoteModule` from Module Federation
/// whose source types are `Remote/ShareInit`) are **not** skipped.
pub(crate) fn is_css_only_module(
  module: &dyn rspack_core::Module,
  module_graph: &rspack_core::ModuleGraph,
) -> bool {
  let source_types = module.source_types(module_graph);
  !source_types.is_empty()
    && source_types
      .iter()
      .all(|t| matches!(t, SourceType::Css | SourceType::CssImport))
    || module.identifier().starts_with("css|")
}

pub(crate) fn chunk_has_builtin_css(chunk_ukey: &ChunkUkey, compilation: &Compilation) -> bool {
  let module_graph = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  chunk_graph.has_chunk_module_by_source_type(chunk_ukey, SourceType::Css, module_graph)
    || chunk_graph.has_chunk_module_by_source_type(chunk_ukey, SourceType::CssImport, module_graph)
}

pub(crate) fn collect_css_only_chunk_chain(
  compilation: &Compilation,
  chunk_ukey: ChunkUkey,
  visited: &mut FxHashSet<ChunkUkey>,
  out: &mut FxIndexSet<ChunkUkey>,
) {
  if !visited.insert(chunk_ukey) {
    return;
  }
  let module_graph = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let has_js =
    chunk_graph.has_chunk_module_by_source_type(&chunk_ukey, SourceType::JavaScript, module_graph);
  if has_js || !chunk_has_builtin_css(&chunk_ukey, compilation) {
    return;
  }

  let mut modules = chunk_graph
    .get_chunk_modules_identifier(&chunk_ukey)
    .iter()
    .copied()
    .collect::<Vec<_>>();
  modules.sort_by_key(|m| module_graph.get_pre_order_index(m).unwrap_or(u32::MAX));

  for module_id in modules {
    let mut deps = module_graph
      .get_outgoing_deps_in_order(&module_id)
      .filter_map(|dep_id| {
        let dep = module_graph.dependency_by_id(dep_id);
        Some((dep.source_order()?, *dep_id))
      })
      .collect::<Vec<_>>();
    deps.sort_by_key(|(order, _)| *order);

    for (_, dep_id) in deps {
      let Some(conn) = module_graph.connection_by_dependency_id(&dep_id) else {
        continue;
      };
      if !conn.is_target_active(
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
      let target_chunks = chunk_graph.get_module_chunks(*conn.module_identifier());
      if target_chunks.len() == 1
        && let Some(&target_chunk) = target_chunks.iter().next()
        && target_chunk != chunk_ukey
      {
        collect_css_only_chunk_chain(compilation, target_chunk, visited, out);
      }
    }
  }

  out.insert(chunk_ukey);
}

fn replace_preserved_asset_import_binding(
  source: BoxSource,
  original_binding: &str,
  final_binding: &str,
) -> BoxSource {
  if original_binding == final_binding {
    return source;
  }

  let content = source.source().into_string_lossy();
  let matches = content
    .match_indices(original_binding)
    .map(|(start, _)| (start as u32, (start + original_binding.len()) as u32))
    .collect::<Vec<_>>();
  if matches.is_empty() {
    return source;
  }

  let mut source = ReplaceSource::new(source);
  for (start, end) in matches {
    source.replace(start, end, final_binding.to_string(), None);
  }
  source.boxed()
}

#[inline]
fn get_chunk(compilation: &Compilation, chunk_ukey: ChunkUkey) -> &Chunk {
  compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(&chunk_ukey)
}

use crate::EsmLibraryPlugin;

// Imports and re-exports for one source share a position, even after binding optimizations.
#[derive(Default)]
pub(super) struct RequestSlot {
  pub imports: ConcatSource,
  pub re_exports: ConcatSource,
}

type RequestSlots = FxIndexMap<RawImportSource, RequestSlot>;

impl EsmLibraryPlugin {
  fn get_entrypoint(chunk_ukey: ChunkUkey, compilation: &Compilation) -> Option<&ChunkGroup> {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&chunk_ukey);
    let group = chunk.groups().iter().next()?;
    let group = compilation
      .build_chunk_graph_artifact
      .chunk_group_by_ukey
      .expect_get(group);
    let mut stack = vec![group];
    let mut visited = FxHashSet::default();

    while let Some(group) = stack.pop() {
      if !visited.insert(group.ukey) {
        continue;
      }

      if group.kind.is_entrypoint() {
        return Some(group);
      }

      stack.extend(group.parents_iterable().map(|group| {
        compilation
          .build_chunk_graph_artifact
          .chunk_group_by_ukey
          .expect_get(group)
      }));
    }

    None
  }

  pub(crate) fn get_runtime_chunk(chunk_ukey: ChunkUkey, compilation: &Compilation) -> ChunkUkey {
    Self::get_entrypoint(chunk_ukey, compilation).map_or(chunk_ukey, |group| {
      group.get_runtime_chunk(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    })
  }

  pub(crate) fn get_entry_chunk(chunk_ukey: ChunkUkey, compilation: &Compilation) -> ChunkUkey {
    Self::get_entrypoint(chunk_ukey, compilation)
      .map_or(chunk_ukey, ChunkGroup::get_entrypoint_chunk)
  }

  pub(crate) async fn render_chunk(
    &self,
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    asset_info: &mut AssetInfo,
    runtime_template: &RuntimeCodeTemplate,
  ) -> Result<Option<RenderSource>> {
    let module_graph = compilation.get_module_graph();

    // In this phase we only read from the lock, no write happen in this phase, the
    // next write happen only happen for next compile start
    let chunk_link_guard = self.links.borrow();
    let chunk_link = &chunk_link_guard[chunk_ukey];

    let mut chunk_init_fragments: Vec<Box<dyn InitFragment + 'static>> =
      chunk_link.init_fragments.clone();

    let mut replace_auto_public_path = false;
    let mut replace_static_url = false;

    // Same as above, we can only read here, the write happen only at the finish_modules phase
    let concatenated_modules_map = self.concatenated_modules_map.read().await;

    let chunk = get_chunk(compilation, *chunk_ukey);
    let runtime_chunk_ukey = Self::get_runtime_chunk(*chunk_ukey, compilation);
    let entry_chunk_ukey = Self::get_entry_chunk(*chunk_ukey, compilation);
    let is_separate_runtime_chunk =
      runtime_chunk_ukey == *chunk_ukey && runtime_chunk_ukey != entry_chunk_ukey;
    let module_runtime_template = runtime_template;
    let runtime_mode_renderer = renderer_for(runtime_template.render_mode());
    let filename_template = get_js_chunk_filename_template(
      chunk,
      &compilation.options.output,
      &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
    );

    asset_info.set_javascript_module(true);

    let output_path = compilation
      .get_path_with_info(
        &filename_template,
        PathData::default()
          .chunk(chunk.ukey(), compilation)
          .chunk_hash_optional(chunk.rendered_hash(
            &compilation.chunk_hashes_artifact,
            compilation.options.output.hash_digest_length,
          ))
          .chunk_id_optional(chunk.id().map(|id| id.as_str()))
          .chunk_name_optional(chunk.name_for_filename_template())
          .content_hash_optional(chunk.rendered_content_hash_by_source_type(
            &compilation.chunk_hashes_artifact,
            &SourceType::JavaScript,
            compilation.options.output.hash_digest_length,
          ))
          .runtime(chunk.runtime().as_str()),
        asset_info,
      )
      .await?;

    // modules that are not scope hoisted, store in runtime
    let mut decl_source = ConcatSource::default();

    if !chunk_link.decl_modules.is_empty() {
      let hooks = JsPlugin::get_compilation_hooks(compilation.id());
      let module_runtime_scope = compilation
        .runtime_template
        .create_module_code_template()
        .render_runtime_scope();

      let mut decl_inner = ConcatSource::default();
      for m in chunk_link.decl_modules.iter() {
        let module = module_graph
          .module_by_identifier(m)
          .expect("should have module");
        let preserved_asset_import = compilation
          .code_generation_results
          .get(m, Some(chunk.runtime()))
          .data()
          .get::<CodeGenerationDataPreservedAssetImport>()
          .cloned();

        let hooks = hooks.read().await;
        let Some((module_source, init_fragments)) = render_module(
          compilation,
          chunk_ukey,
          module.as_ref(),
          true,
          true,
          false,
          &output_path,
          &hooks,
          module_runtime_template,
          Some(&module_runtime_scope),
        )
        .await?
        else {
          continue;
        };
        drop(hooks);

        let module_source = if let Some(asset_import) = preserved_asset_import {
          replace_auto_public_path = true;
          let source = RawImportSource::Source((asset_import.request().to_string(), None));
          let binding = chunk_link
            .raw_import_stmts
            .get(&source)
            .and_then(|import_spec| import_spec.default_import.as_ref())
            .ok_or_else(|| {
              rspack_error::error!("missing preserved asset import binding for module {m}")
            })?;
          replace_preserved_asset_import_binding(
            module_source,
            asset_import.binding().as_str(),
            binding.as_str(),
          )
        } else {
          module_source
        };

        chunk_init_fragments.extend(init_fragments);
        decl_inner.add(module_source.clone());
      }

      if !decl_inner.source().is_empty() {
        let register_modules =
          runtime_mode_renderer.render_module_registration_ident(runtime_template);
        decl_source.add(RawStringSource::from(format!(
          "{register_modules}.add({{\n"
        )));
        decl_source.add(decl_inner);
        decl_source.add(RawStringSource::from_static("});\n"));
      }
    }

    // present as
    // a.js -> (imported symbol, local symbol)
    // we use rspack_require to load modules that are not scope hoisted
    // and we should also deconflict them
    // const symbol = __rspack_require('./main.js')

    // render cross module links
    let mut runtime_source = ConcatSource::default();
    let mut import_source = ConcatSource::default();
    let mut request_slots: RequestSlots = chunk_link
      .request_order
      .iter()
      .cloned()
      .map(|source| (source, RequestSlot::default()))
      .collect();
    let mut render_source = ConcatSource::default();
    let mut export_specifiers: FxIndexSet<Cow<str>> = Default::default();
    let mut export_default = None;
    let mut imported_chunks = FxIndexMap::<ChunkUkey, FxHashMap<Atom, Atom>>::default();
    let mut runtime_requirements =
      *ChunkGraph::get_chunk_runtime_requirements(compilation, chunk_ukey);

    // render webpack runtime
    if chunk.has_runtime(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey) {
      if is_separate_runtime_chunk {
        asset_info
          .extras
          .insert(RSPACK_ESM_RUNTIME_CHUNK.into(), "true".into());
      }
      // render chunk needs to render *all* runtimes in the whole tree
      let tree_runtime_requirements =
        ChunkGraph::get_tree_runtime_requirements(compilation, chunk_ukey);
      if tree_runtime_requirements.contains(RuntimeGlobals::MODULE_FACTORIES) {
        runtime_source.add(RawStringSource::from(format!(
          r#"
var {} = {{}};
"#,
          runtime_template.render_runtime_variable(&RuntimeVariable::Modules)
        )));
      }
      // A pure runtime chunk has no entry modules of its own; it was split off
      // by optimize_runtime_chunks and only exists to export __rspack_require.
      // An entry-with-runtime chunk (runtimeChunk: false, not split) uses
      // __rspack_require internally but must not export it.
      let is_pure_runtime_chunk = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_entry_modules(chunk_ukey)
        .is_empty();

      // When the entry chunk IS the runtime chunk (runtimeChunk: false without split)
      // and no runtime modules actually use the __rspack_require scope, strip
      // REQUIRE_SCOPE so we don't emit a useless `var __rspack_require = {};`.
      let has_runtime_modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_runtime_modules_iterable(chunk_ukey)
        .next()
        .is_some();
      let effective_tree_requirements = if !is_pure_runtime_chunk
        && !has_runtime_modules
        && !tree_runtime_requirements.contains(RuntimeGlobals::REQUIRE)
      {
        tree_runtime_requirements.difference(RuntimeGlobals::REQUIRE_SCOPE)
      } else {
        *tree_runtime_requirements
      };
      let exports_require_via_runtime_module = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_runtime_modules_iterable(chunk_ukey)
        .any(|runtime_module_id| {
          compilation
            .runtime_modules
            .get(runtime_module_id)
            .is_some_and(|module| module.get_constructor_name() == "ExportRequireRuntimeModule")
        });

      let should_export_require_from_runtime = is_pure_runtime_chunk
        && !exports_require_via_runtime_module
        && effective_tree_requirements
          .intersects(RuntimeGlobals::REQUIRE | RuntimeGlobals::REQUIRE_SCOPE);
      let runtimes = runtime_mode_renderer.render_runtime(RuntimeRenderContext {
        chunk_ukey,
        compilation,
        runtime_requirements: effective_tree_requirements,
        runtime_template: module_runtime_template,
        should_export_require: should_export_require_from_runtime,
      });

      runtime_source.add(runtimes);
      runtime_source.add(RawStringSource::from_static("\n"));
      runtime_source
        .add(render_runtime_modules(compilation, chunk_ukey, module_runtime_template).await?);
      runtime_source.add(RawStringSource::from_static("\n"));

      // Only pure runtime chunks without a runtime-module export need a direct export.
      if let Some(runtime_export) = runtime_mode_renderer
        .render_direct_runtime_export(runtime_template, should_export_require_from_runtime)
      {
        export_specifiers.insert(Cow::Owned(runtime_export));
      }
    }

    // render namespace object before render module contents
    let mut namespace_object_sources = chunk_link
      .namespace_object_sources
      .iter()
      .collect::<Vec<_>>();
    namespace_object_sources.sort_by_key(|(a, _)| *a);
    for (_, namespace) in namespace_object_sources {
      render_source.add(RawStringSource::from(format!("{namespace}\n")));
    }

    let mut already_required = IdentifierIndexSet::default();

    for m in &chunk_link.hoisted_modules {
      let info = concatenated_modules_map
        .get(m)
        .expect("should have info")
        .as_concatenated();
      if info.public_path_auto_replacement == Some(true) {
        replace_auto_public_path = true;
      }
      if info.static_url_replacement {
        replace_static_url = true;
      }
      let source = Self::render_module(info, chunk_link)?;

      if !matches!(compilation.options.output.pathinfo, PathInfo::Bool(false)) {
        render_source.add(RawStringSource::from(format!(
          "// {}\n",
          ChunkGraph::get_module_id(&compilation.module_ids_artifact, *m).map_or_else(
            || {
              let module = module_graph
                .module_by_identifier(m)
                .expect("should have module");
              module
                .readable_identifier(&compilation.options.context)
                .to_string()
            },
            |id| { id.to_string() },
          )
        )));
      }

      render_source.add(Self::render_external_required(
        *m,
        compilation,
        chunk_link,
        &mut already_required,
        module_runtime_template,
      ));
      render_source.add(source);
      render_source.add(RawStringSource::from_static("\n"));

      chunk_init_fragments.extend(info.chunk_init_fragments.clone());

      if info.interop_namespace_object_used {
        render_source.add(RawStringSource::from(format!(
          "var {} = /*#__PURE__*/{}({}, 2);\n",
          info
            .interop_namespace_object_name
            .clone()
            .expect("should have interop_namespace_object_name"),
          module_runtime_template
            .render_runtime_globals(&RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT),
          info
            .namespace_object_name
            .as_ref()
            .expect("should have name")
        )));
      }

      if info.interop_namespace_object2_used {
        render_source.add(RawStringSource::from(format!(
          "var {} = /*#__PURE__*/{}({});\n",
          info
            .interop_namespace_object2_name
            .clone()
            .expect("should have interop_namespace_object2_name"),
          module_runtime_template
            .render_runtime_globals(&RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT),
          info
            .namespace_object_name
            .as_ref()
            .expect("should have name")
        )));
      }

      if info.interop_default_access_used {
        render_source.add(RawStringSource::from(format!(
          "\nvar {} = /*#__PURE__*/{}({});",
          info
            .interop_default_access_name
            .clone()
            .expect("should have interop_default_access_name"),
          module_runtime_template
            .render_runtime_globals(&RuntimeGlobals::COMPAT_GET_DEFAULT_EXPORT),
          info
            .namespace_object_name
            .as_ref()
            .expect("should have name")
        )));
      }
    }

    for (m, required_info) in &chunk_link.required {
      // Skip CSS-only modules (native CSS or extract-css CssModule). They
      // are loaded by the CSS plugin runtime, not by `__rspack_require`.
      if let Some(module) = module_graph.module_by_identifier(m)
        && is_css_only_module(module.as_ref(), module_graph)
      {
        continue;
      }
      if already_required.insert(*m) {
        runtime_requirements.insert(RuntimeGlobals::REQUIRE);
        render_source.add(required_info.render(compilation, module_runtime_template));
        render_source.add(RawStringSource::from_static("\n"));
      }
    }

    // render imports and exports to other chunks
    for required_module in already_required {
      runtime_requirements.insert(RuntimeGlobals::REQUIRE);
      let target_chunk = Self::get_module_chunk(required_module, compilation)?;
      if &target_chunk != chunk_ukey {
        // Skip chunks that have no JavaScript modules. CSS-only chunks
        // produced by `preserveModules` are loaded by the CSS plugin
        // runtime, not by importing the chunk's JS file (it has none).
        if !compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .has_chunk_module_by_source_type(&target_chunk, SourceType::JavaScript, module_graph)
        {
          continue;
        }
        imported_chunks.entry(target_chunk).or_default();
      }
    }

    import_source.add(runtime_mode_renderer.render_runtime_imports(
      RuntimeImportRenderContext {
        compilation,
        chunk_ukey,
        runtime_chunk_ukey: &runtime_chunk_ukey,
        chunk_link,
        runtime_requirements,
        runtime_template: module_runtime_template,
      },
      &mut request_slots,
    ));

    let emit_css_import = rspack_plugin_rslib::is_rslib_css_import_enabled(compilation.id());
    let mut imported_css_chunks = FxIndexSet::<ChunkUkey>::default();
    let mut visited_css_chunks = FxHashSet::<ChunkUkey>::default();

    for (id, imports) in &chunk_link.imports {
      let chunk = Self::get_module_chunk(*id, compilation)?;
      if &chunk == chunk_ukey {
        // ignore self import
        continue;
      }

      // Skip chunks that have no JavaScript modules (e.g. CSS-only chunks
      // produced by `preserveModules` for native CSS or extract-css). The
      // CSS chunk is handled by the CSS plugin's own runtime, not via a
      // JS-side bare import unless `RslibPlugin` enables builtin CSS imports.
      if !compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .has_chunk_module_by_source_type(&chunk, SourceType::JavaScript, module_graph)
      {
        if emit_css_import && chunk_has_builtin_css(&chunk, compilation) {
          collect_css_only_chunk_chain(
            compilation,
            chunk,
            &mut visited_css_chunks,
            &mut imported_css_chunks,
          );
        }
        continue;
      }

      let imported_symbols = imported_chunks.entry(chunk).or_default();
      if imports.is_empty() {
        continue;
      }

      for (imported, local) in imports {
        imported_symbols.insert(imported.clone(), local.clone());
      }
    }

    if emit_css_import && chunk_has_builtin_css(chunk_ukey, compilation) {
      let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
      let mut css_modules = chunk_graph
        .get_chunk_modules_identifier(chunk_ukey)
        .iter()
        .copied()
        .filter(|m| {
          module_graph.module_by_identifier(m).is_some_and(|module| {
            let source_types = module.source_types(module_graph);
            source_types.contains(&SourceType::Css) || source_types.contains(&SourceType::CssImport)
          })
        })
        .collect::<Vec<_>>();
      css_modules.sort_by_key(|m| module_graph.get_pre_order_index(m).unwrap_or(u32::MAX));
      for css_module in css_modules {
        let mut deps = module_graph
          .get_outgoing_deps_in_order(&css_module)
          .filter_map(|dep_id| {
            let dep = module_graph.dependency_by_id(dep_id);
            Some((dep.source_order()?, *dep_id))
          })
          .collect::<Vec<_>>();
        deps.sort_by_key(|(order, _)| *order);
        for (_, dep_id) in deps {
          let Some(conn) = module_graph.connection_by_dependency_id(&dep_id) else {
            continue;
          };
          if !conn.is_target_active(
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
          let target_chunks = chunk_graph.get_module_chunks(*conn.module_identifier());
          if target_chunks.len() == 1
            && let Some(&target_chunk) = target_chunks.iter().next()
            && target_chunk != *chunk_ukey
          {
            collect_css_only_chunk_chain(
              compilation,
              target_chunk,
              &mut visited_css_chunks,
              &mut imported_css_chunks,
            );
          }
        }
      }
      imported_css_chunks.insert(*chunk_ukey);
    }

    for css_chunk_ukey in &imported_css_chunks {
      let slot = request_slots
        .entry(RawImportSource::CssChunk(*css_chunk_ukey))
        .or_default();
      let css_chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(css_chunk_ukey);
      slot.imports.add(RawStringSource::from(format!(
        "import \"__RSPACK_ESM_CSS_CHUNK_{}\";\n",
        css_chunk.expect_id().as_str()
      )));
    }

    for (chunk, imported) in &imported_chunks {
      if imported.is_empty()
        && chunk_link
          .re_exports()
          .contains_key(&ReExportFrom::Chunk(*chunk))
      {
        continue;
      }
      let slot = request_slots
        .entry(RawImportSource::Chunk(*chunk))
        .or_default();
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(chunk);

      if imported.is_empty() {
        slot.imports.add(RawStringSource::from(format!(
          "import \"__RSPACK_ESM_CHUNK_{}\";\n",
          chunk.expect_id().as_str()
        )));
      } else {
        let mut stmt = String::with_capacity(imported.len() * 30 + 40);
        stmt.push_str("import { ");
        for (i, (imported_sym, local)) in imported.iter().enumerate() {
          if i > 0 {
            stmt.push_str(", ");
          }
          let imported_name = export_name(imported_sym).expect("should have export_name");
          if imported_sym == local {
            stmt.push_str(&imported_name);
          } else {
            let local_name = export_name(local).expect("should have export_name");
            stmt.push_str(&imported_name);
            stmt.push_str(" as ");
            stmt.push_str(&local_name);
          }
        }
        stmt.push_str(" } from \"__RSPACK_ESM_CHUNK_");
        stmt.push_str(chunk.expect_id().as_str());
        stmt.push_str("\";\n");
        slot.imports.add(RawStringSource::from(stmt));
      }
    }

    // Namespace imports and preserved star exports must use the same request positions.
    let external_fragments =
      Self::collect_module_external_fragments_in_render_order([&chunk_init_fragments]);
    let mut moved_fragment_keys = FxHashSet::default();
    for fragment in external_fragments {
      let contents = fragment.clone().contents(&mut ChunkRenderContext {})?;
      if contents.end.is_some() {
        continue;
      }
      let Some(source) = Self::parse_external_request(&contents.start) else {
        continue;
      };
      request_slots
        .entry(source)
        .or_default()
        .imports
        .add(RawStringSource::from(contents.start));
      moved_fragment_keys.insert(fragment.key().clone());
    }
    chunk_init_fragments.retain(|fragment| !moved_fragment_keys.contains(fragment.key()));

    // Re-export-only slots after the last import, as well as re-exports whose source is already
    // requested by an import at its slot, can retain the existing footer layout without changing
    // ESM request order. Only earlier re-export-only slots must stay with the imports.
    let last_import_slot = request_slots
      .iter()
      .rposition(|(_, slot)| slot.imports.size() != 0);

    // render star exports
    for (source, export_names) in &chunk_link.raw_star_exports {
      let slot = request_slots
        .entry(RawImportSource::Source((source.clone(), None)))
        .or_default();
      for name in export_names {
        if name == "*" {
          slot.re_exports.add(RawStringSource::from(format!(
            "export * from {};\n",
            rspack_util::json_stringify_str(source)
          )));
        } else {
          let name_str = export_name(name).expect("should have export_name");
          slot.re_exports.add(RawStringSource::from(format!(
            "export * as {name_str} from {};\n",
            rspack_util::json_stringify_str(source)
          )));
        }
      }
    }

    // render re-exports
    for (re_export_from, export_symbols) in chunk_link.re_exports() {
      let mut export_symbols = export_symbols.iter().collect::<Vec<_>>();
      export_symbols.sort_by(|a, b| a.0.cmp(b.0));

      let source = match re_export_from {
        ReExportFrom::Chunk(chunk) => RawImportSource::Chunk(*chunk),
        ReExportFrom::Request(request) => RawImportSource::Source((request.clone(), None)),
      };
      let slot = request_slots.entry(source).or_default();
      let from_str = match re_export_from {
        crate::chunk_link::ReExportFrom::Chunk(chunk_ukey) => {
          let chunk = compilation
            .build_chunk_graph_artifact
            .chunk_by_ukey
            .expect_get(chunk_ukey);
          Cow::Owned(format!("__RSPACK_ESM_CHUNK_{}", chunk.expect_id().as_str()))
        }
        crate::chunk_link::ReExportFrom::Request(request) => Cow::Borrowed(request.as_str()),
      };
      let mut stmt = String::with_capacity(export_symbols.len() * 30 + from_str.len() + 30);
      stmt.push_str("export { ");
      let mut first = true;
      for (imported, exports) in &export_symbols {
        let mut sorted_exports = exports.iter().collect::<Vec<_>>();
        sorted_exports.sort_unstable();
        let imported_name = export_name(imported).expect("should have export_name");
        for exported_name in sorted_exports {
          if !first {
            stmt.push_str(", ");
          }
          first = false;
          stmt.push_str(&imported_name);
          if *imported != exported_name {
            let exported_name_str = export_name(exported_name).expect("should have export_name");
            stmt.push_str(" as ");
            stmt.push_str(&exported_name_str);
          }
        }
      }
      stmt.push_str(" } from \"");
      stmt.push_str(&from_str);
      stmt.push_str("\";\n");
      slot.re_exports.add(RawStringSource::from(stmt));
    }

    let mut re_export_source = ConcatSource::default();
    for (index, (_, slot)) in request_slots.into_iter().enumerate() {
      if slot.imports.size() != 0 {
        import_source.add(slot.imports);
        re_export_source.add(slot.re_exports);
      } else if last_import_slot.is_some_and(|last| index < last) {
        import_source.add(slot.re_exports);
      } else {
        re_export_source.add(slot.re_exports);
      }
    }
    if !imported_chunks.is_empty()
      || !imported_css_chunks.is_empty()
      || !chunk_link.raw_import_stmts.is_empty()
    {
      import_source.add(RawStringSource::from_static("\n"));
    }

    // render init fragments
    let mut final_source = ConcatSource::default();
    if let Some(hashbang) = &chunk_link.hashbang {
      final_source.add(RawStringSource::from(hashbang.clone()));
    }
    for directive in &chunk_link.directives {
      final_source.add(RawStringSource::from(format!("{directive}\n")));
    }
    final_source.add(import_source.boxed());
    final_source.add(render_init_fragments(
      ConcatSource::new([
        runtime_source.boxed(),
        decl_source.boxed(),
        render_source.boxed(),
      ])
      .boxed(),
      chunk_init_fragments,
      &mut ChunkRenderContext {},
    )?);

    let mut exports = chunk_link.exports().iter().collect::<Vec<_>>();
    exports.sort_by(|a, b| a.0.cmp(b.0));
    for decl_before_export in chunk_link.decl_before_exports.iter() {
      final_source.add(RawStringSource::from(decl_before_export.clone()));
    }

    for (raw_symbol, exports) in exports {
      let mut exports = exports.iter().collect::<Vec<_>>();
      exports.sort_unstable();
      for exported_name in exports {
        let is_default = exported_name == "default";

        if is_default {
          if export_default.is_none() {
            export_default = Some(raw_symbol);
          } else {
            // multiple export default
            export_specifiers.insert(Cow::Owned(
              export_name(raw_symbol)
                .expect("should have export_name")
                .into_owned(),
            ));
          }
        } else if raw_symbol == exported_name {
          export_specifiers.insert(Cow::Owned(
            export_name(raw_symbol)
              .expect("should have export_name")
              .into_owned(),
          ));
        } else {
          let raw_symbol_name = export_name(raw_symbol).expect("should have export_name");
          let exported_name_str = export_name(exported_name).expect("should have export_name");
          export_specifiers.insert(Cow::Owned(format!(
            "{raw_symbol_name} as {exported_name_str}"
          )));
        }
      }
    }

    // Keep side-effect-only Node chunks explicitly in ESM form.
    // We only emit `export {};` when the chunk would otherwise render no export syntax at all.
    let should_render_empty_export = compilation.platform.is_node()
      && !runtime_mode_renderer.renders_inline_runtime_exports(compilation, chunk_ukey)
      && export_specifiers.is_empty()
      && chunk_link.raw_star_exports.is_empty()
      && chunk_link.re_exports().is_empty()
      && export_default.is_none();

    if !export_specifiers.is_empty() {
      let mut export_str = String::with_capacity(export_specifiers.len() * 20);
      export_str.push_str("export { ");
      for (i, s) in export_specifiers.iter().enumerate() {
        if i > 0 {
          export_str.push_str(", ");
        }
        export_str.push_str(s);
      }
      export_str.push_str(" };\n");
      final_source.add(RawStringSource::from(export_str));
    }

    final_source.add(re_export_source);

    if let Some(default_export) = export_default {
      final_source.add(RawStringSource::from(format!(
        "export default {default_export};\n",
      )));
    }

    if should_render_empty_export {
      final_source.add(RawStringSource::from_static("export {};\n"));
    }

    let final_source = if replace_auto_public_path {
      let mut replace_source = ReplaceSource::new(final_source);
      let replacements: Vec<_> = AUTO_PUBLIC_PATH_MATCHER
        .find_iter(&replace_source.source().into_string_lossy())
        .collect();
      if !replacements.is_empty() {
        let relative = get_undo_path(
          &output_path,
          compilation.options.output.path.to_string(),
          true,
        );
        for range in replacements {
          replace_source.replace(range.start as u32, range.end as u32, relative.clone(), None);
        }
      }

      // concate module does this by render_module()
      // however esm module does not have concate module,
      // some replacement needs to be done here
      replace_source.boxed()
    } else {
      Arc::new(final_source)
    };

    let final_source = if replace_static_url {
      // concate module does this by render_module()
      // however esm module does not have concate module,
      // some replacement needs to be done here
      replace_static_url_placeholders(compilation, None, &output_path, final_source).await?
    } else {
      final_source
    };
    Ok(Some(RenderSource {
      source: final_source,
    }))
  }

  pub fn render_module(
    info: &ConcatenatedModuleInfo,
    chunk_link: &ChunkLinkContext,
  ) -> Result<ReplaceSource> {
    let Some(mut source) = info.source.clone() else {
      return Err(rspack_error::Error::error(format!(
        "module: {} has no source",
        info.module
      )));
    };

    if let Some(analysis) = &info.analysis {
      for ident in analysis.unresolved_references() {
        if let Some(binding_ref) = chunk_link.refs.get(ident.name.as_str()) {
          let final_name = match binding_ref {
            Ref::Symbol(symbol_ref) => Cow::Owned(symbol_ref.render()),
            Ref::Inline(inline) => Cow::Borrowed(inline),
          };
          let name = if ident.shorthand {
            format!("{}: {}", ident.name, final_name)
          } else {
            final_name.into_owned()
          };
          source.replace(ident.span.real_lo(), ident.span.real_hi() + 2, name, None);
        }
      }
      for symbol in analysis
        .symbol_groups()
        .filter(|&symbol| analysis.is_top_level(symbol))
      {
        if let Some(internal_name) = info.get_internal_name(analysis.symbol_name(symbol))
          && internal_name != analysis.symbol_name(symbol)
        {
          analysis.rename_symbol(symbol, internal_name, &mut source);
        }
      }
    }

    if let Some(pos) = info.trailing_semicolon_position {
      source.insert_static(pos, ";", None);
    }

    Ok(source)
  }

  pub fn render_external_required(
    root: ModuleIdentifier,
    compilation: &Compilation,
    chunk_link: &ChunkLinkContext,
    already_required: &mut IdentifierIndexSet,
    runtime_template: &RuntimeCodeTemplate,
  ) -> ConcatSource {
    let mut source = ConcatSource::default();
    let module_graph = compilation.get_module_graph();

    for (id, interop_info) in &chunk_link.required {
      if !interop_info.from_module.contains(&root) {
        continue;
      }
      // Skip CSS-only modules (native CSS or extract-css CssModule). They
      // are loaded by the CSS plugin runtime, not by `__rspack_require`.
      if let Some(module) = module_graph.module_by_identifier(id)
        && is_css_only_module(module.as_ref(), module_graph)
      {
        continue;
      }
      if !already_required.insert(*id) {
        continue;
      }

      source.add(interop_info.render(compilation, runtime_template));
    }

    source
  }
}
