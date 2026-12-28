use std::{hash::Hash, sync::Arc};

use rspack_cacheable::{cacheable, cacheable_dyn, with::AsPreset};
use rspack_core::{
  AsContextDependency, CodeGenerationPublicPathAutoReplace, Compilation, ConnectionState,
  Dependency, DependencyCategory, DependencyCodeGeneration, DependencyCondition,
  DependencyConditionFn, DependencyId, DependencyRange, DependencyTemplate, DependencyTemplateType,
  DependencyType, ExportsInfoArtifact, JavascriptParserUrl, Module, ModuleDependency, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleGraphConnection, RuntimeGlobals, RuntimeSpec,
  SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, URLStaticMode, UsedByExports,
};
use rspack_hash::RspackHasher;
use rspack_util::concat_string;

use crate::{Atom, connection_active_used_by_exports, runtime::AUTO_PUBLIC_PATH_PLACEHOLDER};

#[cacheable]
#[derive(Debug)]
pub struct URLDependency {
  id: DependencyId,
  #[cacheable(with=AsPreset)]
  request: Atom,
  range: DependencyRange,
  range_url: DependencyRange,
  used_by_exports: Option<Arc<UsedByExports>>,
  mode: Option<JavascriptParserUrl>,
}

impl URLDependency {
  pub fn new(
    request: Atom,
    range: DependencyRange,
    range_url: DependencyRange,
    mode: Option<JavascriptParserUrl>,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      request,
      range,
      range_url,
      used_by_exports: None,
      mode,
    }
  }

  pub fn set_used_by_exports(&mut self, used_by_exports: Option<Arc<UsedByExports>>) {
    self.used_by_exports = used_by_exports;
  }

  pub fn used_by_exports(&self) -> Option<&UsedByExports> {
    self.used_by_exports.as_deref()
  }

  /// Replace the arguments of `new URL(request, import.meta.url)` with the given
  /// request, keeping the `new URL(...)` call itself untouched.
  pub fn replace_request(&self, source: &mut TemplateReplaceSource, request: String) {
    source.replace(
      self.range_url.start,
      self.range_url.end,
      concat_string!(request, ", import.meta.url"),
      None,
    );
  }
}

#[cacheable_dyn]
impl Dependency for URLDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Url
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::NewUrl
  }

  fn url_mode(&self) -> Option<JavascriptParserUrl> {
    self.mode
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for URLDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    Some(DependencyCondition::new(URLDependencyCondition))
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for URLDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    if matches!(self.mode, Some(JavascriptParserUrl::NewUrlRelative)) {
      compilation
        .get_module_graph()
        .get_module_by_dependency_id(&self.id)
        .is_some_and(|module| is_static_url_target(module.as_ref()))
        .hash(hasher);
    }
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(URLDependencyTemplate::template_type())
  }
}

impl AsContextDependency for URLDependency {}

#[derive(Debug, Clone, Default)]
pub struct URLDependencyTemplate;

pub static URL_STATIC_PLACEHOLDER: &str = "RSPACK_AUTO_URL_STATIC_PLACEHOLDER_";

/// Whether `url: "new-url-relative"` renders `new URL()` to this target as a
/// static relative URL. Only an emitted `asset/resource` file has one; any other
/// target is referenced through the module registry.
pub fn is_static_url_target(module: &dyn Module) -> bool {
  module
    .build_info()
    .asset
    .as_ref()
    .is_some_and(|asset| asset.data_url.is_resource())
}

impl URLDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::NewUrl)
  }
}

impl DependencyTemplate for URLDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<URLDependency>()
      .expect("URLDependencyTemplate should be used for URLDependency");
    let TemplateContext {
      compilation,
      runtime,
      runtime_template,
      ..
    } = code_generatable_context;

    // Tree shaking removed this `new URL()`: its target is not code generated,
    // so render nothing that refers to it.
    let module_graph = compilation.get_module_graph();
    if let Some(connection) = module_graph.connection_by_dependency_id(&dep.id)
      && !connection.is_target_active(
        module_graph,
        *runtime,
        &compilation.module_graph_cache_artifact,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        &compilation.exports_info_artifact,
      )
    {
      source.replace(
        dep.range.start,
        dep.range.end,
        "/* unused asset import */ undefined".to_string(),
        None,
      );
      return;
    }

    let is_static_url = || {
      module_graph
        .get_module_by_dependency_id(&dep.id)
        .is_some_and(|module| is_static_url_target(module.as_ref()))
    };

    match dep.mode {
      Some(JavascriptParserUrl::Relative) => {
        source.replace(
          dep.range.start,
          dep.range.end,
          format!(
            "/* asset import */ new {}({}({}))",
            runtime_template.render_runtime_globals(&RuntimeGlobals::RELATIVE_URL),
            runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE),
            runtime_template.module_id(compilation, &dep.id, &dep.request, false),
          ),
          None,
        );
      }
      Some(JavascriptParserUrl::NewUrlRelative) if is_static_url() => {
        code_generatable_context.data.insert(URLStaticMode);
        code_generatable_context
          .data
          .insert(CodeGenerationPublicPathAutoReplace(true));
        source.replace(
          dep.range.start,
          dep.range.end,
          format!(
            "new URL({}, import.meta.url)",
            rspack_util::json_stringify_str(&format!(
              "{AUTO_PUBLIC_PATH_PLACEHOLDER}{URL_STATIC_PLACEHOLDER}{}",
              dep.id.as_u32()
            )),
          ),
          None,
        );
      }
      Some(JavascriptParserUrl::NewUrlRelative) => {
        // No emitted file to point a relative URL at (an inline asset or a
        // non-asset module): take the URL from the module itself, which for
        // `asset/inline` is its data URI.
        let request = format!(
          "/* asset import */ {}({})",
          runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE),
          runtime_template.module_id(compilation, &dep.id, &dep.request, false),
        );
        dep.replace_request(source, request);
      }
      _ => {
        source.replace(
          dep.range_url.start,
          dep.range_url.end,
          format!(
            "/* asset import */{}({}), {}",
            runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE),
            runtime_template.module_id(compilation, &dep.id, &dep.request, false),
            runtime_template.render_runtime_globals(&RuntimeGlobals::BASE_URI)
          ),
          None,
        );
      }
    }
  }
}

struct URLDependencyCondition;

impl DependencyConditionFn for URLDependencyCondition {
  fn get_connection_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    let dependency = module_graph.dependency_by_id(&connection.dependency_id);
    let dependency = dependency
      .downcast_ref::<URLDependency>()
      .expect("should be URLDependency");
    ConnectionState::Active(connection_active_used_by_exports(
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
      dependency.used_by_exports.as_deref(),
    ))
  }
}
