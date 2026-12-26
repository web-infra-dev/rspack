use rspack_cacheable::{cacheable, cacheable_dyn, with::AsPreset};
use rspack_core::{
  AsContextDependency, Compilation, Dependency, DependencyCategory, DependencyCodeGeneration,
  DependencyDiagnosticsContext, DependencyId, DependencyRange, DependencyType, ExportsInfoArtifact,
  ModuleDependency, ReferencedExport, RuntimeSpec,
};
use rspack_error::{Diagnostic, Error, Severity};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_intern::Atom;
use smol_str::SmolStr;

/// A named import, shared by ICSS, `@value`, and cross-file `composes`.
/// For `@value color as accent from "./colors.css"`, this owns the request,
/// imported name `color`, and local name `accent`. Export definitions and symbol
/// uses refer to its ID; it establishes the module edge without rewriting CSS.
#[cacheable]
#[derive(Debug, RspackHash)]
pub struct CssIcssImportDependency {
  #[rspack_hash(skip)]
  id: DependencyId,
  request: String,
  #[cacheable(with=AsPreset)]
  import_name: Atom,
  #[cacheable(with=AsPreset)]
  local_name: SmolStr,
  range: DependencyRange,
  // Dependencies are already hashed in source order.
  #[rspack_hash(skip)]
  source_order: Option<i32>,
}

impl CssIcssImportDependency {
  pub fn new(
    request: String,
    import_name: Atom,
    local_name: SmolStr,
    range: DependencyRange,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      request,
      import_name,
      local_name,
      range,
      source_order: None,
    }
  }

  pub(crate) fn import_name(&self) -> &str {
    self.import_name.as_str()
  }

  pub(crate) fn local_name(&self) -> &str {
    self.local_name.as_str()
  }

  pub fn set_source_order(&mut self, source_order: i32) {
    self.source_order = Some(source_order);
  }
}

#[cacheable_dyn]
impl Dependency for CssIcssImportDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::CssCompose
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::CssIcssImport
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn source_order(&self) -> Option<i32> {
    self.source_order
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    // ICSS values can be inlined through multiple reexports into a consumer's CSS.
    rspack_core::AffectType::Transitive
  }

  fn get_diagnostics(
    &self,
    module_graph: &rspack_core::ModuleGraph,
    _module_graph_cache: &rspack_core::ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    diagnostics_context: &DependencyDiagnosticsContext,
  ) -> Option<Vec<Diagnostic>> {
    let target_id = module_graph.get_resolved_module(&self.id)?;
    let target = module_graph.module_by_identifier(target_id)?;
    if target.first_error().is_some() || crate::utils::is_css_target(target.as_ref()) {
      return None;
    }
    let parent_module_identifier = module_graph.get_parent_module(&self.id)?;
    let parent_module = module_graph.module_by_identifier(parent_module_identifier)?;
    let message = format!(
      "Cannot import CSS symbol '{}' from non-CSS module '{}' (module type: '{}')",
      self.import_name,
      self.request,
      target.module_type()
    );
    let mut error = if self.range.start < self.range.end
      && let Some(source) = diagnostics_context.module_source(parent_module.as_ref())
    {
      Error::from_shared_source(
        Some(source),
        self.range.start as usize,
        self.range.end as usize,
        "CSS ICSS import error".to_string(),
        message,
      )
    } else {
      let mut error = rspack_error::error!(message);
      error.code = Some("CSS ICSS import error".into());
      error
    };
    error.severity = Severity::Error;
    error.hide_stack = Some(true);
    let mut diagnostic = Diagnostic::from(error);
    diagnostic.module_identifier = Some(*parent_module_identifier);
    Some(vec![diagnostic])
  }

  fn get_referenced_exports(
    &self,
    module_graph: &rspack_core::ModuleGraph,
    _module_graph_cache: &rspack_core::ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<&RuntimeSpec>,
  ) -> Vec<ReferencedExport> {
    let Some(module) = module_graph
      .get_resolved_module(&self.id)
      .and_then(|id| module_graph.module_by_identifier(id))
    else {
      return vec![ReferencedExport::from(Atom::from(
        self.import_name.as_str(),
      ))];
    };
    if !crate::utils::is_css_target(module.as_ref()) {
      return vec![];
    }
    let name = crate::css_exports::css_export_name(module.as_ref(), &self.import_name);
    vec![ReferencedExport::from(Atom::from(name.as_str()))]
  }
}

#[cacheable_dyn]
impl ModuleDependency for CssIcssImportDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for CssIcssImportDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    _compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    RspackHash::hash(self, hasher);
  }
}
impl AsContextDependency for CssIcssImportDependency {}
