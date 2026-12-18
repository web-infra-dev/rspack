use std::hash::{Hash, Hasher};

use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsModuleDependency, DependencyCodeGeneration, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, InitFragmentExt, InitFragmentKey,
  InitFragmentStage, ModuleIdentifier, NormalInitFragment, RuntimeGlobals, TemplateContext,
  TemplateReplaceSource,
};
use rspack_util::{identifier::make_paths_relative, json_stringify_str};
use rustc_hash::FxHasher;

use crate::init_fragment_ext::{clone_default_interop_fragment_at, clone_esm_import_fragment_at};

#[cacheable]
#[derive(Debug)]
pub struct MockMethodDependency {
  call_expr_range: DependencyRange,
  callee_range: DependencyRange,
  // Intentionally stored as `DependencyRange` so hoist insertion positions
  // remain cacheable and survive persistent cache restore.
  statement_range: Option<DependencyRange>,
  request: String,
  hoist: bool,
  method: MockMethod,
  /// Byte offset (end of the last call argument's expression, before any
  /// trailing comma) at which to inject the clean `request` literal as the
  /// trailing argument of the emitted `rstest_*` call, e.g. turning
  /// `rstest_mock(id, factory)` into `rstest_mock(id, factory, "request")`.
  /// `None` skips injection — used for `rs.hoisted` (no request) and the 1-arg
  /// auto-mock form (whose request is carried by the synthetic-target
  /// dependency's suffix instead, to avoid colliding at the same offset).
  args_request_end: Option<u32>,
  /// Source order of the ESM import that provides the `rs` or `rstest`
  /// binding. The import must run before hoisted callbacks that use other API
  /// members such as `rs.fn()`.
  test_api_import_source_order: Option<i32>,
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockMethod {
  Mock,
  DoMock,
  MockRequire,
  DoMockRequire,
  Unmock,
  Hoisted,
}

impl MockMethodDependency {
  pub fn new(
    call_expr_range: DependencyRange,
    callee_range: DependencyRange,
    request: String,
    hoist: bool,
    method: MockMethod,
  ) -> Self {
    Self {
      call_expr_range,
      callee_range,
      statement_range: None,
      request,
      hoist,
      method,
      args_request_end: None,
      test_api_import_source_order: None,
    }
  }

  pub fn new_with_statement_range(
    call_expr_range: DependencyRange,
    callee_range: DependencyRange,
    statement_range: DependencyRange,
    request: String,
    hoist: bool,
    method: MockMethod,
  ) -> Self {
    Self {
      call_expr_range,
      callee_range,
      statement_range: Some(statement_range),
      request,
      hoist,
      method,
      args_request_end: None,
      test_api_import_source_order: None,
    }
  }

  /// Set the request-injection offset. See [`Self::args_request_end`].
  pub fn with_request_arg_end(mut self, end: Option<u32>) -> Self {
    self.args_request_end = end;
    self
  }

  pub fn with_test_api_import_source_order(mut self, source_order: Option<i32>) -> Self {
    self.test_api_import_source_order = source_order;
    self
  }

  pub(crate) fn should_hoist(&self) -> bool {
    self.hoist && MockMethodDependencyTemplate::get_hoist_flag(&self.method).is_some()
  }

  fn hoist_id(&self, context: &str, module_identifier: ModuleIdentifier) -> String {
    let normalized = make_paths_relative(context, module_identifier.as_str());
    let mut hasher = FxHasher::default();
    normalized.hash(&mut hasher);
    format!(
      "{:016x}-{}-{}",
      hasher.finish(),
      self.call_expr_range.start,
      self.call_expr_range.end
    )
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for MockMethodDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(MockMethodDependencyTemplate::template_type())
  }
}

impl AsModuleDependency for MockMethodDependency {}
impl AsContextDependency for MockMethodDependency {}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct MockMethodDependencyTemplate;

impl MockMethodDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::RstestHoistMock)
  }
}

impl DependencyTemplate for MockMethodDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let TemplateContext {
      compilation,
      init_fragments,
      runtime_template,
      module,
      ..
    } = code_generatable_context;
    let dep = dep
      .as_any()
      .downcast_ref::<MockMethodDependency>()
      .expect("MockMethodDependencyTemplate can only be applied to MockMethodDependency");

    let request = &dep.request;
    let require_name = runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE);
    let hoist_id = dep.hoist_id(compilation.options.context.as_str(), module.identifier());

    let hoist_flag = Self::get_hoist_flag(&dep.method);
    let mock_method = Self::get_mock_method(&dep.method);

    if dep.hoist
      && let Some(flag) = hoist_flag
    {
      // Step 1: Add placeholder init fragment for hoistable methods
      Self::add_placeholder_fragment(init_fragments, flag, &hoist_id, request);
    }

    if (dep.hoist && hoist_flag.is_some()) || dep.method == MockMethod::Hoisted {
      // Step 2: Hoist the import that provides the test API before all hoisted code,
      // including secondary `rs.hoisted(...)` calls inside an already-hoisted statement.
      Self::hoist_test_api_import(init_fragments, dep.test_api_import_source_order);
    }

    // Step 3: Transform the source code
    Self::transform_source(
      source,
      dep,
      &require_name,
      mock_method,
      hoist_flag,
      &hoist_id,
      request,
    );

    // Inject the request as the call's trailing arg (before any trailing comma,
    // valid for `rs.mock('x', f,)`) so a dynamic `import(request)` resolves to the
    // mock by request. See `args_request_end` for the `None` cases.
    if let Some(end) = dep.args_request_end {
      source.replace(end, end, format!(", {}", json_stringify_str(request)), None);
    }
  }
}

impl MockMethodDependencyTemplate {
  /// Get the hoist flag string for methods that need hoisting
  fn get_hoist_flag(method: &MockMethod) -> Option<&'static str> {
    match method {
      MockMethod::Mock => Some("MOCK"),
      MockMethod::MockRequire => Some("MOCKREQUIRE"),
      MockMethod::Unmock => Some("UNMOCK"),
      MockMethod::Hoisted => Some("HOISTED"),
      MockMethod::DoMock | MockMethod::DoMockRequire => None,
    }
  }

  /// Get the runtime method name
  fn get_mock_method(method: &MockMethod) -> &'static str {
    match method {
      MockMethod::Mock => "rstest_mock",
      MockMethod::DoMock => "rstest_do_mock",
      MockMethod::MockRequire => "rstest_mock_require",
      MockMethod::DoMockRequire => "rstest_do_mock_require",
      MockMethod::Unmock => "rstest_unmock",
      MockMethod::Hoisted => "rstest_hoisted",
    }
  }

  /// Add a placeholder init fragment that marks where hoisted code should be inserted.
  ///
  /// `StageESMImports` ordering contract (position -> fragment):
  /// - `-3`: the hoisted test API import (see [`Self::hoist_test_api_import`])
  /// - `-2`: this placeholder — mock registrations run before any user module is
  ///   evaluated, so an `importActual` subgraph still sees mocked transitive deps
  /// - `-1`: `importActual` imports (see `dependency/esm_import.rs`) — evaluated
  ///   after mocks are registered (registration does not run mock factories) but
  ///   before normal imports, so factories that spread an `importActual` binding
  ///   observe an initialized value once they lazily run
  /// - `>= 1`: normal ESM imports (`source_order` starts at 1)
  fn add_placeholder_fragment(
    init_fragments: &mut Vec<Box<dyn rspack_core::InitFragment>>,
    flag: &str,
    hoist_id: &str,
    request: &str,
  ) {
    let init = NormalInitFragment::new(
      format!("/* RSTEST:{flag}:{hoist_id}:{request}:PLACEHOLDER */;"),
      InitFragmentStage::StageESMImports,
      -2,
      InitFragmentKey::Const(format!("rstest mock_hoist {hoist_id}")),
      None,
    );
    init_fragments.push(init.boxed());
  }

  /// Hoist the ESM import that provides the test API to the very top of the module.
  ///
  /// This ensures that `rs.fn()` and other utilities are available inside
  /// `rs.hoisted()` callbacks regardless of which module re-exports the API.
  ///
  /// We achieve this by inserting a higher-priority fragment with the same key.
  /// Since ESMImport's merge logic returns the first fragment when its runtime_condition is true,
  /// our new fragment will take precedence and the original will be ignored.
  fn hoist_test_api_import(
    init_fragments: &mut Vec<Box<dyn rspack_core::InitFragment>>,
    source_order: Option<i32>,
  ) {
    let Some(source_order) = source_order else {
      return;
    };

    let Some(fragment) = init_fragments.iter().find(|fragment| {
      fragment.stage() == InitFragmentStage::StageESMImports
        && fragment.position() == source_order
        && matches!(fragment.key(), InitFragmentKey::ESMImport(_))
    }) else {
      return;
    };

    let target_key = fragment.key();
    if init_fragments.iter().any(|existing| {
      existing.stage() == InitFragmentStage::StageESMImports
        && existing.position() == -3
        && existing.key() == target_key
    }) {
      return;
    }

    // Create a new fragment with higher priority (position=-3, before the mock
    // placeholder at -2 and importActual imports at -1) and insert at the beginning.
    let Some(test_api_import) = clone_esm_import_fragment_at(fragment, -3, str::to_string) else {
      return;
    };
    let default_interop = init_fragments
      .iter()
      .find(|fragment| {
        fragment.stage() == InitFragmentStage::StageESMImports
          && fragment.position() == source_order
          && matches!(fragment.key(), InitFragmentKey::ESMDefaultInterop(_))
      })
      .and_then(|fragment| clone_default_interop_fragment_at(fragment, -3));
    init_fragments.insert(0, test_api_import);
    if let Some(default_interop) = default_interop {
      init_fragments.insert(1, default_interop);
    }
  }

  /// Transform the source code by:
  /// 1. Adding hoist markers (HOIST_START/HOIST_END) around the code to be hoisted
  /// 2. Replacing the original callee with the runtime method
  fn transform_source(
    source: &mut TemplateReplaceSource,
    dep: &MockMethodDependency,
    require_name: &str,
    mock_method: &str,
    hoist_flag: Option<&str>,
    hoist_id: &str,
    request: &str,
  ) {
    if dep.hoist
      && let Some(flag) = hoist_flag
    {
      let hoist_marker = format!("{flag}:{hoist_id}:{request}");
      if let Some(stmt_range) = dep.statement_range {
        // Case 1: Variable declaration with hoisting (e.g., `const mocks = rs.hoisted(...)`)
        // Wrap the entire statement with hoist markers
        Self::transform_with_statement_hoist(
          source,
          stmt_range,
          require_name,
          mock_method,
          &hoist_marker,
          &dep.callee_range,
        );
      } else {
        // Case 2: Standalone call with hoisting (e.g., `rs.hoisted(...)` or `rs.mock(...)`)
        // Wrap just the call expression with hoist markers
        Self::transform_with_call_hoist(
          source,
          dep,
          require_name,
          mock_method,
          &hoist_marker,
          &dep.callee_range,
        );
      }
    } else {
      // Case 3: No hoisting needed (e.g., `rs.doMock(...)`)
      // Just replace the callee
      Self::transform_without_hoist(source, require_name, mock_method, &dep.callee_range);
    }
  }

  /// Transform for variable declarations that need hoisting.
  /// Example: `const mocks = rs.hoisted(() => {...})`
  /// Result: `/* HOIST_START */const mocks = __rspack_require.rstest_hoisted(() => {...})/* HOIST_END */`
  fn transform_with_statement_hoist(
    source: &mut TemplateReplaceSource,
    stmt_range: DependencyRange,
    require_name: &str,
    mock_method: &str,
    hoist_marker: &str,
    callee_range: &DependencyRange,
  ) {
    // Insert HOIST_START before the statement
    source.replace(
      stmt_range.start,
      stmt_range.start,
      format!("/* RSTEST:{hoist_marker}:HOIST_START */"),
      None,
    );

    // Insert HOIST_END after the statement
    source.replace(
      stmt_range.end,
      stmt_range.end,
      format!("\n/* RSTEST:{hoist_marker}:HOIST_END */"),
      None,
    );

    // Comment out original callee and replace with runtime method
    // `rs.hoisted` -> `/* rs.hoisted */ __rspack_require.rstest_hoisted`
    source.replace_static(callee_range.start, callee_range.start, "/* ", None);
    source.replace(
      callee_range.end,
      callee_range.end,
      format!(" */ {require_name}.{mock_method}"),
      None,
    );
  }

  /// Transform for standalone calls that need hoisting.
  /// Example: `rs.mock('./foo', () => {...})`
  /// Result: `/* rs.mock */ /* HOIST_START */__rspack_require.rstest_mock('./foo', () => {...})/* HOIST_END */`
  fn transform_with_call_hoist(
    source: &mut TemplateReplaceSource,
    dep: &MockMethodDependency,
    require_name: &str,
    mock_method: &str,
    hoist_marker: &str,
    callee_range: &DependencyRange,
  ) {
    // Comment out original callee and add HOIST_START + runtime method
    source.replace_static(callee_range.start, callee_range.start, "/* ", None);
    source.replace(
      callee_range.end,
      callee_range.end,
      format!(" */ /* RSTEST:{hoist_marker}:HOIST_START */{require_name}.{mock_method}"),
      None,
    );

    // Insert HOIST_END after the call expression
    source.replace(
      dep.call_expr_range.end,
      dep.call_expr_range.end,
      format!("\n/* RSTEST:{hoist_marker}:HOIST_END */"),
      None,
    );
  }

  /// Transform for calls without hoisting.
  /// Example: `rs.doMock('./foo', () => {...})`
  /// Result: `/* rs.doMock */ __rspack_require.rstest_do_mock('./foo', () => {...})`
  fn transform_without_hoist(
    source: &mut TemplateReplaceSource,
    require_name: &str,
    mock_method: &str,
    callee_range: &DependencyRange,
  ) {
    source.replace_static(callee_range.start, callee_range.start, "/* ", None);
    source.replace(
      callee_range.end,
      callee_range.end,
      format!(" */ {require_name}.{mock_method}"),
      None,
    );
  }
}
