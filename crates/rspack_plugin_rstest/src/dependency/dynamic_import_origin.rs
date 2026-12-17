use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsModuleDependency, DependencyCodeGeneration, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, RuntimeGlobals, TemplateContext,
  TemplateReplaceSource,
};
use rspack_util::json_stringify_str;

#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OriginCallKind {
  /// Rewrites a dynamic `import(specifier[, attributes])` call.
  /// When `has_attributes` is false, a `void 0` placeholder is emitted so
  /// `origin` always lands at the 3rd argument position the runtime expects.
  DynamicImport { has_attributes: bool },
  /// Rewrites a non-literal `rs.importMock(specifier)` call.
  ImportMock,
  /// Rewrites a non-literal `rs.requireMock(specifier)` call.
  RequireMock,
}

#[cacheable]
#[derive(Debug)]
pub struct RstestDynamicImportOriginDependency {
  callee_range: DependencyRange,
  args_end: u32,
  origin_path: String,
  kind: OriginCallKind,
}

impl RstestDynamicImportOriginDependency {
  pub fn new(
    callee_range: DependencyRange,
    args_end: u32,
    has_attributes: bool,
    origin_path: String,
  ) -> Self {
    Self {
      callee_range,
      args_end,
      origin_path,
      kind: OriginCallKind::DynamicImport { has_attributes },
    }
  }

  pub fn new_mock(
    callee_range: DependencyRange,
    args_end: u32,
    origin_path: String,
    is_import: bool,
  ) -> Self {
    Self {
      callee_range,
      args_end,
      origin_path,
      kind: if is_import {
        OriginCallKind::ImportMock
      } else {
        OriginCallKind::RequireMock
      },
    }
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for RstestDynamicImportOriginDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(RstestDynamicImportOriginDependencyTemplate::template_type())
  }
}

impl AsModuleDependency for RstestDynamicImportOriginDependency {}
impl AsContextDependency for RstestDynamicImportOriginDependency {}

#[cacheable]
#[derive(Debug, Clone)]
pub struct RstestDynamicImportOriginDependencyTemplate {
  /// Resolved callee for dynamic `import()` rewrites — rstest's own
  /// `functionName` override or the `output.importFunctionName` fallback.
  /// `None` when only `update_*_mock_api` is active.
  function_name: Option<String>,
}

impl RstestDynamicImportOriginDependencyTemplate {
  pub fn new(function_name: Option<String>) -> Self {
    Self { function_name }
  }

  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::RstestDynamicImportOrigin)
  }
}

impl DependencyTemplate for RstestDynamicImportOriginDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<RstestDynamicImportOriginDependency>()
      .expect(
        "RstestDynamicImportOriginDependencyTemplate can only be applied to \
         RstestDynamicImportOriginDependency",
      );

    match dep.kind {
      OriginCallKind::ImportMock | OriginCallKind::RequireMock => {
        let require = code_generatable_context
          .runtime_template
          .render_runtime_globals(&RuntimeGlobals::REQUIRE);
        let method = if dep.kind == OriginCallKind::ImportMock {
          "import_mock"
        } else {
          "require_mock"
        };
        source.replace(
          dep.callee_range.start,
          dep.callee_range.end,
          format!("{require}.rstest_{method}"),
          None,
        );
        source.replace(
          dep.args_end,
          dep.args_end,
          format!(", {}", json_stringify_str(&dep.origin_path)),
          None,
        );
      }
      OriginCallKind::DynamicImport { has_attributes } => {
        let function_name = self.function_name.clone().unwrap_or_default();
        source.replace(
          dep.callee_range.start,
          dep.callee_range.end,
          function_name,
          None,
        );

        // `void 0` (rather than the identifier `undefined`) for the missing
        // attributes slot — `undefined` can be shadowed by a local binding.
        let tail = if has_attributes {
          format!(", {}", json_stringify_str(&dep.origin_path))
        } else {
          format!(", void 0, {}", json_stringify_str(&dep.origin_path))
        };
        source.replace(dep.args_end, dep.args_end, tail, None);
      }
    }
  }
}
