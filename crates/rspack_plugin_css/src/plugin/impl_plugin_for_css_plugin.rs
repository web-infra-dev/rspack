#![allow(clippy::comparison_chain)]

use std::sync::{Arc, LazyLock};

use atomic_refcell::AtomicRefCell;
use rspack_collections::IdentifierMap;
use rspack_core::{
  AssetInfo, BoxModule, Chunk, ChunkGraph, ChunkKind, ChunkUkey, Compilation,
  CompilationContentHash, CompilationId, CompilationParams, CompilationRenderManifest,
  CompilationRuntimeRequirementInTree, CompilerCompilation, CssBuildInfo, CssConditionalImportKey,
  CssExportType, DependencyType, ManifestAssetType, Module, ModuleFactoryCreateData, ModuleGraph,
  ModuleRuleEffect, ModuleType, NormalModule, NormalModuleCreateData,
  NormalModuleFactoryCreateModuleClass, ParserAndGenerator, PathData, Plugin, PublicPath,
  RenderManifestEntry, RuntimeGlobals, RuntimeModule, RuntimeModuleExt, SourceType,
  css_module_render_conditions_identifier, get_css_chunk_filename_template, is_source_equal,
  rspack_sources::{BoxSource, CachedSource, ReplaceSource, Source, SourceExt},
};
use rspack_error::{Diagnostic, Result, ToStringResultToRspackResultExt, error};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_hook::plugin_hook;
use rspack_util::fx_hash::FxDashMap;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use smol_str::SmolStr;

use crate::{
  CssPlugin,
  dependency::{CssIcssImportDependency, CssImportDependencyTemplate, CssUrlDependencyTemplate},
  parser_and_generator::{
    CodeGenerationDataUnusedLocalIdent, CssParserAndGenerator, CssSourceBuilder,
  },
  plugin::{CssModulesPluginHooks, CssModulesRenderSource},
  runtime::CssLoadingRuntimeModule,
  utils::{
    AUTO_PUBLIC_PATH_MATCHER, css_dependency_meta, css_module_has_charset,
    css_module_is_import_dependency, css_module_resource, css_render_conditions_from_module,
  },
};

/// Safety with [atomic_refcell::AtomicRefCell]:
///
/// We should make sure that there's no read-write and write-write conflicts for each hook instance by looking up [CssPlugin::get_compilation_hooks_mut]
type ArcCssModulesPluginHooks = Arc<AtomicRefCell<CssModulesPluginHooks>>;

struct CssModuleRenderSources {
  source_before_hooks: BoxSource,
  rendered_source: BoxSource,
}

// Cap conditional @import nesting depth to prevent unbounded module-graph growth.
const MAX_CSS_IMPORT_CONDITION_DEPTH: usize = 64;

static COMPILATION_HOOKS_MAP: LazyLock<FxDashMap<CompilationId, ArcCssModulesPluginHooks>> =
  LazyLock::new(Default::default);

impl CssPlugin {
  pub fn get_compilation_hooks(id: CompilationId) -> ArcCssModulesPluginHooks {
    if !COMPILATION_HOOKS_MAP.contains_key(&id) {
      COMPILATION_HOOKS_MAP.insert(id, Default::default());
    }
    COMPILATION_HOOKS_MAP
      .get(&id)
      .expect("should have js plugin drive")
      .clone()
  }

  pub fn get_compilation_hooks_mut(id: CompilationId) -> ArcCssModulesPluginHooks {
    COMPILATION_HOOKS_MAP.entry(id).or_default().clone()
  }

  fn get_chunk_unused_local_idents(
    compilation: &Compilation,
    chunk: &Chunk,
    css_modules: &[&dyn Module],
  ) -> HashSet<SmolStr> {
    css_modules
      .iter()
      .filter_map(|module| {
        let module_id = &module.identifier();
        let code_gen_result = compilation
          .code_generation_results
          .get(module_id, Some(chunk.runtime()));
        code_gen_result
          .data()
          .get::<CodeGenerationDataUnusedLocalIdent>()
          .map(|data| &data.idents)
      })
      .flat_map(|data| data.iter().cloned())
      .collect()
  }

  async fn render_chunk(
    &self,
    compilation: &Compilation,
    mg: &ModuleGraph,
    chunk: &Chunk,
    output_path: &str,
    css_import_modules: Vec<&dyn Module>,
    css_modules: Vec<&dyn Module>,
  ) -> Result<(BoxSource, Vec<Diagnostic>)> {
    let css_plugin_hooks = Self::get_compilation_hooks(compilation.id());
    let hooks = css_plugin_hooks.borrow();
    let (ordered_css_modules, conflicts) =
      Self::get_ordered_chunk_css_modules(chunk, compilation, css_import_modules, css_modules);
    let source =
      Self::render_chunk_to_source(compilation, chunk, &ordered_css_modules, &hooks).await?;

    let content = source.source().into_string_lossy();
    let auto_public_path_matches: Vec<_> = AUTO_PUBLIC_PATH_MATCHER.find_iter(&content).collect();
    let source = if !auto_public_path_matches.is_empty() {
      let mut replace = ReplaceSource::new(source);
      let relative = PublicPath::render_auto_public_path(compilation, output_path);
      for range in auto_public_path_matches {
        replace.replace(range.start as u32, range.end as u32, relative.clone(), None);
      }
      replace.boxed()
    } else {
      source.boxed()
    };
    let mut diagnostics = vec![];
    if let Some(conflicts) = conflicts {
      diagnostics.extend(conflicts.into_iter().map(|conflict| {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(&conflict.chunk);

        let failed_module = mg
          .module_by_identifier(&conflict.failed_module)
          .expect("should have module");
        let selected_module = mg
          .module_by_identifier(&conflict.selected_module)
          .expect("should have module");

        let mut diagnostic = Diagnostic::warn(
          "Conflicting order".into(),
          format!(
            "chunk {}\nConflicting order between {} and {}",
            chunk
              .name()
              .unwrap_or(chunk.id().expect("should have chunk id").as_str()),
            failed_module.readable_identifier(&compilation.options.context),
            selected_module.readable_identifier(&compilation.options.context)
          ),
        );
        diagnostic.file = Some(output_path.to_owned().into());
        diagnostic.chunk = Some(chunk.ukey().as_u32());
        diagnostic
      }));
    }
    Ok((source, diagnostics))
  }

  async fn render_chunk_to_source(
    compilation: &Compilation,
    chunk: &Chunk,
    ordered_css_modules: &[&dyn Module],
    hooks: &CssModulesPluginHooks,
  ) -> rspack_error::Result<BoxSource> {
    let module_sources = ordered_css_modules
      .iter()
      .map(|module| {
        let module_id = &module.identifier();
        let render_conditions = css_render_conditions_from_module(*module);
        let code_gen_result = compilation
          .code_generation_results
          .get(module_id, Some(chunk.runtime()));

        Ok(
          code_gen_result
            .get(&SourceType::Css)
            .map(|source| (*module, render_conditions, source)),
        )
      })
      .collect::<Result<Vec<_>>>()?;

    let module_sources = rspack_parallel::scope::<_, Result<_>>(|token| {
      module_sources
        .into_iter()
        .flatten()
        .for_each(|(module, render_conditions, cur_source)| {
          let s = unsafe {
            token.used((
              compilation,
              chunk.ukey(),
              module,
              cur_source,
              render_conditions,
              hooks,
            ))
          };
          s.spawn(
            |(compilation, chunk, module, cur_source, render_conditions, hooks)| async move {
              let mut post_module_container = {
                let mut builder = CssSourceBuilder::new(false);
                if builder.push_css_source(
                  cur_source.clone(),
                  &render_conditions,
                  css_module_has_charset(module),
                ) {
                  builder.push_line();
                }
                CssModulesRenderSource {
                  source: builder.into_source(),
                }
              };

              let chunk_ukey = chunk.as_u32().into();
              // Module package hooks may add module-specific decorations such as pathinfo.
              // Deduplicate the undecorated source but emit the rendered source.
              let source_before_hooks = post_module_container.source.clone();
              hooks
                .render_module_package
                .call(compilation, &chunk_ukey, module, &mut post_module_container)
                .await?;

              Ok((
                module.identifier(),
                CssModuleRenderSources {
                  source_before_hooks,
                  rendered_source: post_module_container.source,
                },
              ))
            },
          );
        });
    })
    .await
    .into_iter()
    .map(|r| r.to_rspack_result())
    .collect::<Result<Vec<_>>>()?;

    let module_sources = module_sources
      .into_iter()
      .collect::<Result<Vec<_>>>()?
      .into_iter()
      .collect::<IdentifierMap<_>>();
    Ok(Self::render_ordered_css_sources(
      ordered_css_modules,
      &module_sources,
    ))
  }

  fn render_ordered_css_sources(
    ordered_css_modules: &[&dyn Module],
    module_sources: &IdentifierMap<CssModuleRenderSources>,
  ) -> BoxSource {
    let mut non_import_css_sources = HashMap::<_, Vec<_>>::default();
    for module in ordered_css_modules
      .iter()
      .filter(|module| !css_module_is_import_dependency(**module))
    {
      let identifier = module.identifier();
      if let Some(resource) = css_module_resource(*module)
        && let Some(source) = module_sources.get(&identifier)
      {
        non_import_css_sources
          .entry(resource)
          .or_default()
          .push(&source.source_before_hooks);
      }
    }

    let mut builder = CssSourceBuilder::new(false);
    for module in ordered_css_modules {
      let identifier = module.identifier();
      if css_module_is_import_dependency(*module)
        && css_render_conditions_from_module(*module).is_empty()
        && let Some(resource) = css_module_resource(*module)
        && let Some(source) = module_sources.get(&identifier)
        && non_import_css_sources.get(resource).is_some_and(|sources| {
          sources.iter().any(|other| {
            source.source_before_hooks.size() == other.size()
              && is_source_equal(source.source_before_hooks.as_ref(), (*other).as_ref())
          })
        })
      {
        if css_module_has_charset(*module) {
          builder.set_has_charset();
        }
        continue;
      }

      if let Some(source) = module_sources.get(&identifier) {
        if css_module_has_charset(*module) {
          builder.set_has_charset();
        }
        builder.push_css_source(source.rendered_source.clone(), &[], false);
      }
    }

    builder.into_source()
  }
}

const CSS_MODULE_TYPES: [ModuleType; 4] = [
  ModuleType::Css,
  ModuleType::CssGlobal,
  ModuleType::CssModule,
  ModuleType::CssAuto,
];

#[plugin_hook(NormalModuleFactoryCreateModuleClass for CssPlugin)]
fn create_module_class(
  &self,
  create_data: &mut Option<NormalModuleCreateData>,
  resolve_data: &ModuleFactoryCreateData,
) -> Result<Option<BoxModule>> {
  use rspack_core::ModuleExt;

  let Some(data) = create_data.take_if(|data| CSS_MODULE_TYPES.contains(&data.module_type)) else {
    return Ok(None);
  };

  let dependency = &resolve_data.dependencies[0];
  let (import, export_type) = css_dependency_meta(dependency.as_ref());
  let configured_export_type = data
    .rule_options
    .parser
    .as_deref()
    .and_then(|options| options.get_css_module())
    .and_then(|options| options.export_type);
  // Default-link @imports share a module with JS imports when exportType is unset.
  let export_type =
    export_type.filter(|&ty| ty != CssExportType::Link || configured_export_type.is_some());
  let effective_export_type = export_type.or(configured_export_type);
  let conditional_import = import.and_then(|import| {
    let depth = import.render_conditions().count();
    (depth > 0).then_some((import, depth))
  });
  let (id, inherited_render_conditions, conditional_import_ancestors) = if let Some((
    import,
    condition_depth,
  )) = conditional_import
  {
    let incoming_ancestors = import.take_conditional_import_ancestors();
    for extra_dep in &resolve_data.dependencies[1..] {
      if let (Some(extra_import), _) = css_dependency_meta(extra_dep.as_ref()) {
        extra_import.take_conditional_import_ancestors();
      }
    }

    if condition_depth > MAX_CSS_IMPORT_CONDITION_DEPTH {
      return Err(error!(
        "Conditional CSS @import nesting depth exceeded the maximum of {MAX_CSS_IMPORT_CONDITION_DEPTH}"
      ));
    }

    let ancestor_key = CssConditionalImportKey {
      request: data.request.as_str().into(),
      module_type: data.module_type,
      layer: data.layer.as_deref().map(Box::from),
      export_type: effective_export_type,
    };
    let conditional_import_ancestors = if let Some(ancestors) = &incoming_ancestors
      && let Some(&ancestor_depth) = ancestors.get(&ancestor_key)
    {
      if condition_depth > ancestor_depth {
        return Err(error!(
          "Circular conditional CSS @import detected for '{}'",
          data.raw_request
        ));
      }
      Some(Arc::clone(ancestors))
    } else {
      let mut next_ancestors = incoming_ancestors.map_or_default(Arc::unwrap_or_clone);
      next_ancestors.insert(ancestor_key, condition_depth);
      Some(Arc::new(next_ancestors))
    };

    let conditions = css_module_render_conditions_identifier(import.render_conditions())
      .expect("condition_depth > 0 implies non-empty render conditions");
    let modifiers: &[&str] = match effective_export_type {
      None => &["css-render-conditions", conditions.as_str()],
      Some(ty) => &[
        "css-render-conditions",
        conditions.as_str(),
        "css-export-type",
        ty.as_str(),
      ],
    };
    (
      NormalModule::create_identifier(&data, modifiers),
      import.render_conditions().cloned().collect(),
      conditional_import_ancestors,
    )
  } else {
    let modifiers: &[&str] = match effective_export_type {
      None => &[],
      Some(ty) => &["css-export-type", ty.as_str()],
    };
    (
      NormalModule::create_identifier(&data, modifiers),
      Vec::new(),
      None,
    )
  };
  let mut module = NormalModule::new(id, data);

  if import.is_some() || export_type.is_some() || dependency.is::<CssIcssImportDependency>() {
    module.build_result_mut().build_info_mut().css = Some(Box::new(CssBuildInfo {
      inherited_render_conditions,
      export_type,
      css_import_dependency: import.is_some(),
      conditional_import_ancestors,
      ..Default::default()
    }));
  }
  Ok(Some(module.boxed()))
}

#[plugin_hook(CompilerCompilation for CssPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  params: &mut CompilationParams,
) -> Result<()> {
  compilation.set_dependency_factory(DependencyType::CssUrl, params.normal_module_factory.clone());
  compilation.set_dependency_factory(
    DependencyType::CssImport,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_factory(
    DependencyType::CssIcssImport,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_template(
    CssImportDependencyTemplate::template_type(),
    Arc::new(CssImportDependencyTemplate::default()),
  );
  compilation.set_dependency_template(
    CssUrlDependencyTemplate::template_type(),
    Arc::new(CssUrlDependencyTemplate::default()),
  );
  Ok(())
}

// Native CSS is configured through module rules (`type: "css*"`), so the runtime
// chunk must carry the css hmr handler whenever such a rule exists, even before any
// stylesheet is imported. Otherwise the first stylesheet added via HMR is emitted but
// never requested, because the runtime baked at the initial build lacks `hmrC.css`.
fn has_css_module_rule(effects: &[ModuleRuleEffect]) -> bool {
  effects
    .iter()
    .filter_map(|effect| effect.r#type)
    .any(|ty| CSS_MODULE_TYPES.contains(&ty))
}

#[plugin_hook(CompilationRuntimeRequirementInTree for CssPlugin)]
async fn runtime_requirements_in_tree(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  all_runtime_requirements: &RuntimeGlobals,
  runtime_requirements: &RuntimeGlobals,
  runtime_requirements_mut: &mut RuntimeGlobals,
  runtime_modules_to_add: &mut Vec<(ChunkUkey, Box<dyn RuntimeModule>)>,
) -> Result<Option<()>> {
  let link_runtime_enabled = CssLoadingRuntimeModule::link_runtime_enabled(compilation, chunk_ukey);
  if !link_runtime_enabled
    && !runtime_requirements
      .intersects(RuntimeGlobals::CSS_INJECT_STYLE | RuntimeGlobals::CSS_STYLE_SHEET)
  {
    return Ok(None);
  }

  // A compilation configured for native css (via a `type: "css*"` module rule) but
  // without any css module yet still needs the css hmr runtime baked into the initial
  // chunk, so a stylesheet added by a later hot update can be requested. Once a css
  // module exists the regular `HAS_CSS_MODULES` gating already covers this. The rule
  // scan is only reached under HMR, so non-watch builds pay nothing.
  let has_css_rule = all_runtime_requirements
    .contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS)
    && has_css_module_rule(&compilation.options.module.effects);
  let hmr_needs_css_runtime =
    has_css_rule && !all_runtime_requirements.contains(RuntimeGlobals::HAS_CSS_MODULES);
  let needs_css_loading_runtime = runtime_requirements.intersects(
    RuntimeGlobals::HAS_CSS_MODULES
      | RuntimeGlobals::CSS_INJECT_STYLE
      | RuntimeGlobals::CSS_STYLE_SHEET,
  ) || (runtime_requirements
    .contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS)
    && has_css_rule);

  if needs_css_loading_runtime {
    runtime_modules_to_add.push((
      *chunk_ukey,
      CssLoadingRuntimeModule::new(&compilation.runtime_template).boxed(),
    ));
  }

  // The link runtime is only used by the jsonp and import chunk loading
  // runtimes; other runtimes only get the style-sheet/inject runtimes below.
  if link_runtime_enabled {
    if all_runtime_requirements.contains(RuntimeGlobals::HAS_CSS_MODULES)
      && all_runtime_requirements.intersects(
        RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS | RuntimeGlobals::ENSURE_CHUNK_HANDLERS,
      )
      || hmr_needs_css_runtime
    {
      runtime_requirements_mut.extend(CssLoadingRuntimeModule::get_runtime_requirements_basic());
    }

    if all_runtime_requirements
      .contains(RuntimeGlobals::HAS_CSS_MODULES | RuntimeGlobals::ENSURE_CHUNK_HANDLERS)
    {
      runtime_requirements_mut
        .extend(CssLoadingRuntimeModule::get_runtime_requirements_with_loading());
      if all_runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS) {
        runtime_requirements_mut
          .extend(CssLoadingRuntimeModule::get_runtime_requirements_with_prefetch());
      }
      if all_runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS) {
        runtime_requirements_mut
          .extend(CssLoadingRuntimeModule::get_runtime_requirements_with_preload());
      }
    }

    if all_runtime_requirements
      .contains(RuntimeGlobals::HAS_CSS_MODULES | RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS)
      || hmr_needs_css_runtime
    {
      runtime_requirements_mut.extend(CssLoadingRuntimeModule::get_runtime_requirements_with_hmr());
    }
  }

  if all_runtime_requirements.contains(RuntimeGlobals::CSS_INJECT_STYLE) {
    let requirements = CssLoadingRuntimeModule::get_runtime_requirements_with_style();
    runtime_requirements_mut.extend(requirements.dependencies | requirements.define);
  }
  if all_runtime_requirements.contains(RuntimeGlobals::CSS_STYLE_SHEET) {
    let requirements = CssLoadingRuntimeModule::get_runtime_requirements_with_style_sheet();
    runtime_requirements_mut.extend(requirements.dependencies | requirements.define);
  }

  Ok(None)
}

#[plugin_hook(CompilationContentHash for CssPlugin)]
fn content_hash(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  hashes: &mut HashMap<SourceType, RspackHasher>,
) -> Result<()> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  let module_graph = compilation.get_module_graph();
  let css_import_modules = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .get_chunk_modules_by_source_type(chunk_ukey, SourceType::CssImport, module_graph);
  let css_modules = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .get_chunk_modules_by_source_type(chunk_ukey, SourceType::Css, module_graph);
  let (ordered_modules, _) =
    Self::get_ordered_chunk_css_modules(chunk, compilation, css_import_modules, css_modules);
  let hasher = hashes
    .entry(SourceType::Css)
    .or_insert_with(|| RspackHasher::from(&compilation.options.output));

  ordered_modules
    .iter()
    .map(|m| {
      (
        compilation
          .code_generation_results
          .get_hash(&m.identifier(), Some(chunk.runtime())),
        ChunkGraph::get_module_id(&compilation.module_ids_artifact, m.identifier()),
      )
    })
    .for_each(|(current, id)| {
      if let Some(current) = current {
        current.hash(hasher);
        id.hash(hasher);
      }
    });

  Ok(())
}

#[plugin_hook(CompilationRenderManifest for CssPlugin)]
async fn render_manifest(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  manifest: &mut Vec<RenderManifestEntry>,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  if matches!(chunk.kind(), ChunkKind::HotUpdate) {
    return Ok(());
  }
  let module_graph = compilation.get_module_graph();
  let css_import_modules = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .get_chunk_modules_by_source_type(chunk_ukey, SourceType::CssImport, module_graph);
  let css_modules = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .get_chunk_modules_by_source_type(chunk_ukey, SourceType::Css, module_graph);
  if css_import_modules.is_empty() && css_modules.is_empty() {
    return Ok(());
  }

  let filename_template = get_css_chunk_filename_template(
    chunk,
    &compilation.options.output,
    &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
  );
  let mut asset_info = AssetInfo::default().with_asset_type(ManifestAssetType::Css);
  let unused_idents = Self::get_chunk_unused_local_idents(compilation, chunk, &css_modules);
  asset_info.set_css_unused_idents(unused_idents);
  let output_path = compilation
    .get_path_with_info(
      filename_template,
      PathData::default()
        .chunk(*chunk_ukey, compilation)
        .chunk_id_optional(chunk.id().map(|id| id.as_str()))
        .chunk_hash_optional(chunk.rendered_hash(
          &compilation.chunk_hashes_artifact,
          compilation.options.output.hash_digest_length,
        ))
        .chunk_name_optional(chunk.name_for_filename_template())
        .content_hash_optional(chunk.rendered_content_hash_by_source_type(
          &compilation.chunk_hashes_artifact,
          &SourceType::Css,
          compilation.options.output.hash_digest_length,
        ))
        .runtime(chunk.runtime().as_str(&compilation.runtime_names)),
      &mut asset_info,
    )
    .await?;

  let (source, more_diagnostics) = compilation
    .chunk_render_cache_artifact
    .use_cache(
      compilation,
      chunk,
      &SourceType::Css,
      &output_path,
      || async {
        let (source, diagnostics) = self
          .render_chunk(
            compilation,
            module_graph,
            chunk,
            &output_path,
            css_import_modules,
            css_modules,
          )
          .await?;
        Ok((CachedSource::new(source).boxed(), diagnostics))
      },
    )
    .await?;

  diagnostics.extend(more_diagnostics);
  manifest.push(RenderManifestEntry {
    source: source.boxed(),
    filename: output_path,
    has_filename: false,
    info: asset_info,
    auxiliary: false,
  });
  Ok(())
}

impl Plugin for CssPlugin {
  fn name(&self) -> &'static str {
    "css"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .tap_reusable_create_module_class(create_module_class::new(self));
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .compilation_hooks
      .runtime_requirement_in_tree
      .tap(runtime_requirements_in_tree::new(self));
    ctx
      .compilation_hooks
      .content_hash
      .tap(content_hash::new(self));
    ctx
      .compilation_hooks
      .render_manifest
      .tap(render_manifest::new(self));

    for module_type in CSS_MODULE_TYPES {
      ctx.register_reusable_parser_and_generator_builder(
        module_type,
        Box::new(|parser_options, generator_options| {
          Box::new(CssParserAndGenerator::new(
            parser_options,
            generator_options,
          )) as Box<dyn ParserAndGenerator>
        }),
      );
    }

    Ok(())
  }

  fn clear_cache(&self, id: CompilationId) {
    COMPILATION_HOOKS_MAP.remove(&id);
  }
}
