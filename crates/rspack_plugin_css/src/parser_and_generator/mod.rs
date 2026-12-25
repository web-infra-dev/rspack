pub mod generator;
pub(crate) mod hash;
mod parser;
mod source_builder;
mod walker;

use std::sync::LazyLock;

use regex::Regex;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsPreset, AsVec},
};
use rspack_collections::IdentifierSet;
use rspack_core::{
  BuildInfo, BuildMetaDefaultObject, BuildMetaExportsType, ChunkGraph, CodeGenerationDataItem,
  Compilation, ConcatenationBailout, CssAutoOrModuleParserOptions, CssBuildInfo, CssExportType,
  DependenciesBlock, DependencyType, ExportsInfoArtifact, GenerateContext, GeneratorOptions,
  Module, ModuleGraph, ModuleIdentifier, ModuleType, NO_SOURCE_TYPE_LIST, NormalModule,
  ParseContext, ParseResult, ParserAndGenerator, ParserOptions, RuntimeSpec, SourceType,
  UsageState,
  rspack_sources::{BoxSource, Source},
};
use rspack_error::{Result, TWithDiagnosticArray};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_intern::Atom;
use rspack_util::fx_hash::FxIndexMap;
use rustc_hash::FxHashSet;
use smol_str::SmolStr;
pub(crate) use source_builder::CssSourceBuilder;

use crate::{
  css_exports::css_export_dependency,
  dependency::CssIcssExportDependency,
  parser_and_generator::{generator::CssModuleGenerator, parser::CssModuleParser},
  utils::{css_generator_options, css_module_injects_style},
};

static REGEX_IS_MODULES: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"\.module(s)?\.[^.]+$").expect("Invalid regex"));

pub(crate) static CSS_MODULE_SOURCE_TYPE_LIST: &[SourceType; 1] = &[SourceType::Css];

pub(crate) static CSS_MODULE_AND_JS_SOURCE_TYPE_LIST: &[SourceType; 2] =
  &[SourceType::Css, SourceType::JavaScript];

pub(crate) static CSS_MODULE_EXPORTS_ONLY_SOURCE_TYPE_LIST: &[SourceType; 1] =
  &[SourceType::JavaScript];

pub type CssExportsRef<'a> = FxIndexMap<&'a str, &'a CssIcssExportDependency>;

#[derive(Debug, Default)]
pub struct CssParserAndGenerator {
  pub hot: bool,
  pub export_type: Option<CssExportType>,
  pub runtime_public_path: bool,
  pub exports_only: bool,
  pub es_module: bool,
}

impl CssParserAndGenerator {
  pub fn new(
    parser_options: Option<&ParserOptions>,
    generator_options: Option<&GeneratorOptions>,
  ) -> Self {
    let export_type = parser_options
      .and_then(ParserOptions::get_css_module)
      .and_then(|options| options.export_type);
    let generator_options = css_generator_options(generator_options);
    let runtime_public_path = generator_options.runtime_public_path.unwrap_or(false);
    let exports_only = generator_options
      .exports_only
      .expect("should have exports_only");
    let es_module = generator_options.es_module.expect("should have es_module");

    Self {
      export_type,
      runtime_public_path,
      exports_only,
      es_module,
      ..Default::default()
    }
  }

  pub(crate) fn effective_export_type(&self, build_info: &BuildInfo) -> Option<CssExportType> {
    build_info
      .css
      .as_deref()
      .and_then(|css| css.export_type)
      .or(self.export_type)
  }
}

fn is_css_module(module_type: &ModuleType, resource_path: Option<&str>) -> bool {
  match module_type {
    ModuleType::CssModule => true,
    ModuleType::CssAuto => resource_path.is_some_and(|path| REGEX_IS_MODULES.is_match(path)),
    _ => false,
  }
}

fn css_parser_options(parser_options: Option<&ParserOptions>) -> &CssAutoOrModuleParserOptions {
  parser_options
    .and_then(ParserOptions::get_css_module)
    .expect("CssParserOptions should be normalized to CssAutoOrModule")
}

pub fn get_used_exports<'a>(
  css_build_info: &'a CssBuildInfo,
  module_graph: &'a ModuleGraph,
  identifier: ModuleIdentifier,
  runtime: Option<&RuntimeSpec>,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Option<CssExportsRef<'a>> {
  let exports = css_build_info.exports()?;
  let exports_info = exports_info_artifact
    .get_exports_info_optional(&identifier)
    .map(|info| info.as_data(exports_info_artifact));

  let all_used = exports_info.as_ref().is_none_or(|info| {
    info.other_exports_info().get_used(runtime) != UsageState::Unused
      && info
        .exports()
        .values_unordered()
        .all(|e| e.get_used(runtime) != UsageState::Unused)
  });
  if all_used {
    let mut used = FxIndexMap::with_capacity_and_hasher(exports.len(), Default::default());
    for (name, id) in exports.iter() {
      used.insert(name.as_str(), css_export_dependency(module_graph, id));
    }
    return Some(used);
  }

  Some(
    exports
      .iter()
      .filter(|(name, _)| {
        let export_info = exports_info
          .as_ref()
          .map(|info| info.get_read_only_export_info(&Atom::from(name.as_str())));

        if let Some(export_info) = export_info {
          export_info.get_used(runtime) != UsageState::Unused
        } else {
          true
        }
      })
      .map(|(name, id)| (name.as_str(), css_export_dependency(module_graph, id)))
      .collect(),
  )
}

fn collect_css_style_reachable_modules(module_graph: &ModuleGraph) -> IdentifierSet {
  let mut reachable = IdentifierSet::default();
  let mut stack = Vec::new();
  for (module_id, module) in module_graph.modules() {
    if !matches!(
      module.module_type(),
      ModuleType::Css | ModuleType::CssAuto | ModuleType::CssModule | ModuleType::CssGlobal
    ) || !css_module_injects_style(module.as_ref())
    {
      continue;
    }
    for conn in module_graph.get_incoming_connections(module_id) {
      let Some(origin_id) = conn.original_module_identifier else {
        continue;
      };
      if origin_id == *module_id {
        continue;
      }
      if matches!(
        module_graph
          .dependency_by_id(&conn.dependency_id)
          .dependency_type(),
        DependencyType::CssIcssImport
      ) && module_graph
        .module_by_identifier(&origin_id)
        .is_some_and(|origin| origin.build_info().css.is_some())
        && reachable.insert(origin_id)
      {
        stack.push(origin_id);
      }
    }
  }
  while let Some(current_id) = stack.pop() {
    for conn in module_graph.get_incoming_connections(&current_id) {
      let Some(origin_id) = conn.original_module_identifier else {
        continue;
      };
      let dep = module_graph.dependency_by_id(&conn.dependency_id);
      if !matches!(
        dep.dependency_type(),
        DependencyType::CssImport | DependencyType::CssIcssImport
      ) {
        continue;
      }
      if module_graph
        .module_by_identifier(&origin_id)
        .is_some_and(|module| module.build_info().css.is_some())
        && reachable.insert(origin_id)
      {
        stack.push(origin_id);
      }
    }
  }
  reachable
}

fn has_reachable_style_export_type(module: &dyn Module, module_graph: &ModuleGraph) -> bool {
  let has_css_deps = module.get_dependencies().iter().any(|dep| {
    matches!(
      dep.dependency_type(),
      DependencyType::CssImport | DependencyType::CssIcssImport
    )
  });
  if !has_css_deps {
    return false;
  }
  module_graph
    .get_or_init_css_style_reachable_modules(collect_css_style_reachable_modules)
    .contains(&module.identifier())
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct CodeGenerationDataUnusedLocalIdent {
  #[cacheable(with=AsVec<AsPreset>)]
  pub(crate) idents: FxHashSet<SmolStr>,
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataUnusedLocalIdent {}

#[async_trait::async_trait]
impl ParserAndGenerator for CssParserAndGenerator {
  fn source_types(&self, module: &dyn Module, module_graph: &ModuleGraph) -> &[SourceType] {
    let export_type = self.effective_export_type(module.build_info());
    if matches!(
      export_type,
      Some(CssExportType::Style | CssExportType::CssStyleSheet | CssExportType::Text)
    ) {
      return CSS_MODULE_EXPORTS_ONLY_SOURCE_TYPE_LIST;
    }

    if module.build_meta().is_css_module() {
      return if self.exports_only {
        CSS_MODULE_EXPORTS_ONLY_SOURCE_TYPE_LIST
      } else {
        CSS_MODULE_AND_JS_SOURCE_TYPE_LIST
      };
    }

    let module_identifier = module.identifier();
    let mut incoming_connections = module_graph.get_incoming_connections(&module_identifier);

    if self.exports_only {
      let is_root_only = incoming_connections
        .next()
        .is_some_and(|conn| conn.original_module_identifier.is_none())
        && incoming_connections.all(|conn| conn.original_module_identifier.is_none());
      return if is_root_only {
        NO_SOURCE_TYPE_LIST
      } else {
        CSS_MODULE_EXPORTS_ONLY_SOURCE_TYPE_LIST
      };
    }

    let mut has_incoming = false;
    let mut all_css_only = true;
    let mut has_entry_or_esm_import = false;
    for conn in incoming_connections {
      has_incoming = true;
      if conn.original_module_identifier.is_none() {
        has_entry_or_esm_import = true;
        continue;
      }

      let dep = module_graph.dependency_by_id(&conn.dependency_id);
      match dep.dependency_type() {
        DependencyType::CssImport => {}
        DependencyType::EsmImport => {
          has_entry_or_esm_import = true;
        }
        _ => {
          all_css_only = false;
          break;
        }
      }
    }
    let no_need_js = has_incoming
      && all_css_only
      && !(has_entry_or_esm_import && has_reachable_style_export_type(module, module_graph));

    if no_need_js {
      CSS_MODULE_SOURCE_TYPE_LIST
    } else {
      CSS_MODULE_AND_JS_SOURCE_TYPE_LIST
    }
  }

  fn size(&self, module: &dyn Module, source_type: Option<&SourceType>) -> f64 {
    match source_type.unwrap_or(&SourceType::Css) {
      SourceType::JavaScript => 42.0,
      SourceType::Css => module
        .build_result()
        .source
        .as_ref()
        .map_or(0, |source| source.size()) as f64,
      _ => unreachable!(),
    }
  }

  async fn parse<'a>(
    &mut self,
    parse_context: ParseContext<'a>,
  ) -> Result<TWithDiagnosticArray<ParseResult>> {
    let generator_options = css_generator_options(parse_context.module_generator_options);
    let parser_options = css_parser_options(parse_context.module_parser_options);
    let named_exports = parser_options
      .named_exports
      .expect("should have named_exports");

    let resource_data = parse_context.effective_resource_data();
    let export_type = {
      let build_info = &mut *parse_context.build_info;
      let build_meta = &mut *parse_context.build_meta;
      let export_type = self.effective_export_type(build_info);

      build_info.strict = true;
      build_meta.set_is_css_module(is_css_module(
        parse_context.module_type,
        resource_data.path().map(|path| path.as_str()),
      ));
      build_meta.set_need_id_in_concatenation(export_type == Some(CssExportType::Style));
      build_meta.exports_type = if named_exports {
        BuildMetaExportsType::Namespace
      } else {
        BuildMetaExportsType::Default
      };
      build_meta.set_default_object(if named_exports {
        BuildMetaDefaultObject::False
      } else {
        BuildMetaDefaultObject::Redirect
      });
      export_type
    };

    CssModuleParser::new(
      generator_options,
      parser_options,
      export_type,
      parse_context,
    )
    .parse()
    .await
  }

  async fn generate(
    &self,
    source: &BoxSource,
    module: &dyn rspack_core::Module,
    generate_context: &mut GenerateContext,
  ) -> Result<BoxSource> {
    let build_info = module.build_info();
    let css_build_info = build_info
      .css
      .as_deref()
      .expect("CSS module should have build info");
    let requested_source_type = generate_context.requested_source_type;
    let generator = CssModuleGenerator::new(
      source.clone(),
      module,
      css_build_info,
      generate_context,
      self.hot,
      self.es_module,
    );
    match requested_source_type {
      SourceType::Css => generator.generate_css_source(),
      SourceType::JavaScript => generator.generate_javascript_source(),
      source_type => panic!("Unsupported source type: {source_type:?}"),
    }
  }

  fn get_concatenation_bailout_reason(
    &self,
    module: &dyn rspack_core::Module,
    mg: &ModuleGraph,
    _cg: &ChunkGraph,
  ) -> Option<ConcatenationBailout> {
    if !self.es_module {
      return Some(ConcatenationBailout::NotEsModule);
    }

    let build_info = module.build_info();
    let export_type = self.effective_export_type(build_info);
    if !self.exports_only && export_type.is_none() {
      return Some(ConcatenationBailout::CssMissingExportConfig);
    }

    if export_type == Some(CssExportType::Style)
      && build_info
        .css
        .as_deref()
        .is_some_and(|css_build_info| css_build_info.has_render_conditions())
    {
      return Some(ConcatenationBailout::ConditionalCssStyle);
    }

    if !self
      .source_types(module, mg)
      .contains(&SourceType::JavaScript)
    {
      return Some(ConcatenationBailout::NoJavaScriptSource);
    }

    None
  }

  async fn get_runtime_hash(
    &self,
    module: &NormalModule,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    self.es_module.hash(&mut hasher);
    self.exports_only.hash(&mut hasher);
    self.runtime_public_path.hash(&mut hasher);
    let export_type = self.effective_export_type(module.build_info());
    export_type.hash(&mut hasher);
    if matches!(
      export_type,
      Some(CssExportType::Text | CssExportType::Style | CssExportType::CssStyleSheet)
    ) {
      compilation.options.css_devtool().hash(&mut hasher);
    }
    hash::hash_css_modules(module, compilation, runtime, self.exports_only, &mut hasher);
    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }

  fn has_runtime_hash(&self) -> bool {
    true
  }
}
