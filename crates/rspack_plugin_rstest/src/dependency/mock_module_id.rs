use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, Dependency, DependencyCategory, DependencyCodeGeneration, DependencyId,
  DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType, ExportsInfoArtifact,
  ForwardId, ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact, ReferencedExport,
  RuntimeSpecRef, TemplateContext, TemplateReplaceSource, create_exports_object_referenced,
};

use super::import::module_id_rstest;

#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockIdKind {
  /// Primary target of a 2-arg `mock`/`doMock`/`mockRequire`/`doMockRequire`
  /// with an inline function factory. The factory replaces the target at runtime
  /// without inspecting its original exports, so lazy barrel re-exports do not
  /// need to be eagerly expanded.
  MockInlineFactory,
  /// Primary target of a 1-arg `mock`/`doMock`/`mockRequire`/`doMockRequire`
  /// (which may fall back to `{ mock: true }` automocking) or a 2-arg call whose
  /// second argument is not an inline function (e.g. `{ spy: true }`, `{ mock: true }`,
  /// a variable, or a call expression).
  MockFull,
  /// Target of `unmock`/`doUnmock`/`unmockRequire`/`doUnmockRequire`.
  /// Does not expand lazy barrel re-exports and does not disable `sideEffects`.
  Unmock,
  /// Synthetic manual mock target (`\0rstest_mock_target:\0X`) or literal
  /// `requireMock`. Needs all exports expanded and marked as referenced.
  ManualOrRequireMock,
}

impl MockIdKind {
  fn forward_id(self) -> ForwardId {
    match self {
      Self::MockInlineFactory | Self::Unmock => ForwardId::Empty,
      Self::MockFull | Self::ManualOrRequireMock => ForwardId::All,
    }
  }

  fn is_mock_target(self) -> bool {
    matches!(self, Self::MockInlineFactory | Self::MockFull)
  }

  fn all_exports_referenced(self) -> bool {
    matches!(self, Self::MockFull | Self::ManualOrRequireMock)
  }
}

#[cacheable]
#[derive(Debug)]
pub struct MockModuleIdDependency {
  pub id: DependencyId,
  pub request: String,
  range: DependencyRange,
  category: DependencyCategory,
  pub suffix: Option<String>,
  missing_module_fallback: Option<String>,
  kind: MockIdKind,
}

impl MockModuleIdDependency {
  pub fn new(
    request: String,
    range: DependencyRange,
    category: DependencyCategory,
    suffix: Option<String>,
    kind: MockIdKind,
  ) -> Self {
    Self {
      range,
      request,
      id: DependencyId::new(),
      category,
      suffix,
      missing_module_fallback: None,
      kind,
    }
  }

  pub fn with_request(&self, request: String) -> Self {
    Self {
      id: self.id,
      request,
      range: self.range,
      category: self.category,
      suffix: self.suffix.clone(),
      missing_module_fallback: self.missing_module_fallback.clone(),
      kind: self.kind,
    }
  }

  pub fn with_missing_module_fallback(mut self, fallback: String) -> Self {
    self.missing_module_fallback = Some(fallback);
    self
  }

  pub fn has_missing_module_fallback(&self) -> bool {
    self.missing_module_fallback.is_some()
  }

  pub fn is_mock_target(&self) -> bool {
    self.kind.is_mock_target()
  }

  pub fn is_unmock(&self) -> bool {
    self.kind == MockIdKind::Unmock
  }
}

#[cacheable_dyn]
impl Dependency for MockModuleIdDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &self.category
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::RstestMockModuleId
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn get_referenced_exports(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<RuntimeSpecRef<'_>>,
  ) -> Vec<ReferencedExport> {
    if self.kind.all_exports_referenced() {
      create_exports_object_referenced()
    } else {
      vec![]
    }
  }

  fn forward_id(&self) -> ForwardId {
    self.kind.forward_id()
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for MockModuleIdDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn weak(&self) -> bool {
    false
  }

  fn get_optional(&self) -> bool {
    true
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for MockModuleIdDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(MockModuleIdDependencyTemplate::template_type())
  }
}

impl AsContextDependency for MockModuleIdDependency {}

#[derive(Debug, Clone, Default)]
pub struct MockModuleIdDependencyTemplate;

impl MockModuleIdDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::RstestMockModuleId)
  }
}

impl DependencyTemplate for MockModuleIdDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<MockModuleIdDependency>()
      .expect("MockModuleIdDependencyTemplate should only be used for MockModuleIdDependency");

    let module_id = if code_generatable_context
      .compilation
      .get_module_graph()
      .module_identifier_by_dependency_id(&dep.id)
      .is_none()
      && let Some(fallback) = &dep.missing_module_fallback
    {
      fallback.clone()
    } else {
      module_id_rstest(
        code_generatable_context.compilation,
        code_generatable_context.runtime_template,
        &dep.id,
        &dep.request,
      )
    };

    let replacement = match dep.suffix.as_deref() {
      Some(suffix) => format!("{module_id}{suffix}"),
      None => module_id,
    };

    source.replace(dep.range.start, dep.range.end, replacement, None);
  }
}
