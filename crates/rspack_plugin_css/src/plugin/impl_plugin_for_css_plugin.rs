#![allow(clippy::comparison_chain)]

use std::sync::{Arc, LazyLock, Mutex};

use atomic_refcell::AtomicRefCell;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AssetInfo, BoxModule, Chunk, ChunkGraph, ChunkKind, ChunkUkey, Compilation,
  CompilationContentHash, CompilationId, CompilationParams, CompilationRenderManifest,
  CompilationRuntimeRequirementInTree, CompilerCompilation, CssBuildInfo, CssExportType,
  CssInheritedRenderCondition, CssModuleRenderCondition, DependencyType, ManifestAssetType, Module,
  ModuleFactoryCreateData, ModuleGraph, ModuleIdentifier, ModuleLayer, ModuleRuleEffect,
  ModuleType, NormalModule, NormalModuleCreateData, NormalModuleFactoryCreateModuleClass,
  ParserAndGenerator, PathData, Plugin, PublicPath, RenderManifestEntry, RuntimeGlobals,
  RuntimeModule, RuntimeModuleExt, SourceType, css_module_render_conditions_identifier,
  get_css_chunk_filename_template, is_source_equal, iter_css_module_render_conditions,
  rspack_sources::{BoxSource, CachedSource, ReplaceSource, Source, SourceExt},
};
use rspack_error::{Diagnostic, Result, ToStringResultToRspackResultExt};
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
    resolve_css_import_cycle_conditions,
  },
};

/// Most extra copies conditional `@import` chains may make of stylesheets in one
/// compilation: a file importing the next twice doubles them with each file.
const MAX_CSS_IMPORT_COPIES: isize = 1000;

/// Safety with [atomic_refcell::AtomicRefCell]:
///
/// We should make sure that there's no read-write and write-write conflicts for each hook instance by looking up [CssPlugin::get_compilation_hooks_mut]
type ArcCssModulesPluginHooks = Arc<AtomicRefCell<CssModulesPluginHooks>>;

struct CssModuleRenderSources {
  source_before_hooks: BoxSource,
  rendered_source: BoxSource,
}

#[derive(Debug)]
struct CssResolvedImportConditions {
  inherited_render_conditions: Vec<CssInheritedRenderCondition>,
  render_condition: CssModuleRenderCondition,
  id: ModuleIdentifier,
}

type CssImportBaseKey = (
  SmolStr,
  ModuleType,
  Option<ModuleLayer>,
  Option<CssExportType>,
);

#[derive(Debug)]
struct CssImportCopyLimiter {
  first_copies: HashMap<CssImportBaseKey, CssResolvedImportConditions>,
  identifiers: IdentifierSet,
  left: isize,
}

impl Default for CssImportCopyLimiter {
  fn default() -> Self {
    Self {
      first_copies: HashMap::default(),
      identifiers: IdentifierSet::default(),
      left: MAX_CSS_IMPORT_COPIES,
    }
  }
}

static COMPILATION_HOOKS_MAP: LazyLock<FxDashMap<CompilationId, ArcCssModulesPluginHooks>> =
  LazyLock::new(Default::default);

static COMPILATION_IMPORT_COPIES_MAP: LazyLock<
  FxDashMap<CompilationId, Mutex<CssImportCopyLimiter>>,
> = LazyLock::new(Default::default);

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
  resolve_data: &mut ModuleFactoryCreateData,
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

  let (id, inherited_render_conditions, render_condition) = if let Some(import) = import {
    let (inherited, own) = resolve_css_import_cycle_conditions(import, &data.request);
    let conditions_key =
      css_module_render_conditions_identifier(iter_css_module_render_conditions(&inherited, &own));
    let modifiers: &[&str] = match (conditions_key.as_deref(), effective_export_type) {
      (None, None) => &[],
      (Some(key), None) => &["css-render-conditions", key],
      (None, Some(ty)) => &["css-export-type", ty.as_str()],
      (Some(key), Some(ty)) => &["css-render-conditions", key, "css-export-type", ty.as_str()],
    };
    let candidate_id = NormalModule::create_identifier(&data, modifiers);
    let base_key = (
      SmolStr::new(&data.request),
      data.module_type,
      data.layer.clone(),
      effective_export_type,
    );
    let limiter_entry = COMPILATION_IMPORT_COPIES_MAP
      .entry(resolve_data.compilation_id())
      .or_default();
    let mut limiter = limiter_entry
      .lock()
      .expect("CSS import copy limiter lock poisoned");
    if let Some(first) = limiter.first_copies.get(&base_key) {
      if limiter.identifiers.contains(&candidate_id) {
        (candidate_id, inherited, own)
      } else if limiter.left > 0 {
        limiter.left -= 1;
        limiter.identifiers.insert(candidate_id);
        (candidate_id, inherited, own)
      } else {
        let fallback = (
          first.id,
          first.inherited_render_conditions.clone(),
          first.render_condition.clone(),
        );
        if limiter.left == 0 {
          limiter.left -= 1;
          let mut diagnostic = Diagnostic::error(
            "CSS @import error".into(),
            format!(
              "Conditional CSS @import rules reach stylesheets under more than {MAX_CSS_IMPORT_COPIES} extra chains of conditions; the remaining imports were merged into the first copy of their stylesheet"
            ),
          );
          diagnostic.loc = dependency.loc();
          diagnostic.module_identifier = resolve_data.issuer_identifier;
          resolve_data.diagnostics.push(diagnostic);
        }
        fallback
      }
    } else {
      limiter.first_copies.insert(
        base_key,
        CssResolvedImportConditions {
          inherited_render_conditions: inherited.clone(),
          render_condition: own.clone(),
          id: candidate_id,
        },
      );
      limiter.identifiers.insert(candidate_id);
      (candidate_id, inherited, own)
    }
  } else {
    let modifiers: &[&str] = match effective_export_type {
      None => &[],
      Some(ty) => &["css-export-type", ty.as_str()],
    };
    (
      NormalModule::create_identifier(&data, modifiers),
      Vec::new(),
      CssModuleRenderCondition::default(),
    )
  };

  let mut module = NormalModule::new(id, data);

  if import.is_some() || export_type.is_some() || dependency.is::<CssIcssImportDependency>() {
    module.build_result_mut().build_info_mut().css = Some(Box::new(CssBuildInfo {
      inherited_render_conditions,
      render_condition,
      export_type,
      css_import_dependency: import.is_some(),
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
        .runtime(chunk.runtime().as_str()),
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
      .create_module_class
      .tap(create_module_class::new(self));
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
      ctx.register_parser_and_generator_builder(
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
    COMPILATION_IMPORT_COPIES_MAP.remove(&id);
  }
}
