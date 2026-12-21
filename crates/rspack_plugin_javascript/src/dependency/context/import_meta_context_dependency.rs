use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsModuleDependency, Context, ContextDependency, ContextOptions, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyId, DependencyRange, DependencyTemplate,
  DependencyTemplateType, DependencyType, ExportsInfoArtifact, ModuleGraph,
  ModuleGraphCacheArtifact, ResourceIdentifier, TemplateContext, TemplateReplaceSource,
  context_identifier,
};
use rspack_error::Diagnostic;

use super::create_resource_identifier_for_context_dependency;

#[cacheable]
#[derive(Debug)]
pub struct ImportMetaContextDependency {
  id: DependencyId,
  options: ContextOptions,
  range: DependencyRange,
  resource_identifier: ResourceIdentifier,
  optional: bool,
  critical: rspack_core::DependencyCriticalState,
  kind: ImportMetaContextDependencyKind,
}

#[cacheable]
#[derive(Debug, Clone, Copy)]
enum ImportMetaContextDependencyKind {
  WebpackContext,
  Glob,
}

impl ImportMetaContextDependency {
  pub fn new(options: ContextOptions, range: DependencyRange, optional: bool) -> Self {
    Self::new_with_kind(
      options,
      range,
      optional,
      ImportMetaContextDependencyKind::WebpackContext,
    )
  }

  pub fn new_glob(options: ContextOptions, range: DependencyRange, optional: bool) -> Self {
    Self::new_with_kind(
      options,
      range,
      optional,
      ImportMetaContextDependencyKind::Glob,
    )
  }

  fn new_with_kind(
    options: ContextOptions,
    range: DependencyRange,
    optional: bool,
    kind: ImportMetaContextDependencyKind,
  ) -> Self {
    let context = match kind {
      ImportMetaContextDependencyKind::WebpackContext => None,
      ImportMetaContextDependencyKind::Glob => options
        .glob
        .as_deref()
        .and_then(|glob| context_identifier(&glob.compiler_context, &glob.context)),
    };
    let resource_identifier =
      create_resource_identifier_for_context_dependency(context.as_deref(), &options);
    Self {
      options,
      range,
      resource_identifier,
      optional,
      id: DependencyId::new(),
      critical: Default::default(),
      kind,
    }
  }

  fn dependency_type_value(&self) -> DependencyType {
    match self.kind {
      ImportMetaContextDependencyKind::WebpackContext => DependencyType::ImportMetaContext,
      ImportMetaContextDependencyKind::Glob => DependencyType::ImportMetaGlob,
    }
  }
}

#[cacheable_dyn]
impl Dependency for ImportMetaContextDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    match self.kind {
      ImportMetaContextDependencyKind::WebpackContext => &DependencyType::ImportMetaContext,
      ImportMetaContextDependencyKind::Glob => &DependencyType::ImportMetaGlob,
    }
  }

  fn get_context(&self) -> Option<&Context> {
    match self.kind {
      ImportMetaContextDependencyKind::WebpackContext => None,
      ImportMetaContextDependencyKind::Glob => {
        self.options.glob.as_deref().map(|glob| &glob.context)
      }
    }
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }

  fn get_diagnostics(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _context: &rspack_core::DependencyDiagnosticsContext,
  ) -> Option<Vec<Diagnostic>> {
    self.critical().map(|critical| vec![critical])
  }
}

impl ContextDependency for ImportMetaContextDependency {
  fn request(&self) -> &str {
    &self.options.request
  }

  fn options(&self) -> &ContextOptions {
    &self.options
  }

  fn resource_identifier(&self) -> &str {
    &self.resource_identifier
  }

  fn get_optional(&self) -> bool {
    self.optional
  }

  fn type_prefix(&self) -> rspack_core::ContextTypePrefix {
    rspack_core::ContextTypePrefix::Normal
  }

  fn critical(&self) -> Option<Diagnostic> {
    self.critical.get()
  }

  fn set_critical(&self, critical: Option<Diagnostic>) {
    self.critical.set(critical);
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ImportMetaContextDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(DependencyTemplateType::Dependency(
      self.dependency_type_value(),
    ))
  }
}

impl AsModuleDependency for ImportMetaContextDependency {}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ImportMetaContextDependencyTemplate;

impl ImportMetaContextDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::ImportMetaContext)
  }

  pub fn glob_template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::ImportMetaGlob)
  }
}

impl DependencyTemplate for ImportMetaContextDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ImportMetaContextDependency>()
      .expect("ImportMetaContextDependencyTemplate should be used for ImportMetaContextDependency");

    let TemplateContext {
      compilation,
      runtime_template,
      ..
    } = code_generatable_context;

    let content =
      runtime_template.module_raw(compilation, &dep.id, &dep.options.request, dep.optional);
    source.replace(dep.range.start, dep.range.end, content, None);
  }
}
