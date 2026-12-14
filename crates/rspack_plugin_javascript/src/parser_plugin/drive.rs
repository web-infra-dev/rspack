#[cfg(allocative)]
use rspack_util::rspack_allocative;
use rustc_hash::FxHashSet;
use swc_next_ecma_ast::{
  AssignmentExpression, AwaitExpression, BinaryExpression, CallExpression, ChainExpression, Class,
  ClassElement, ConditionalExpression, ExportDefaultDeclarationKind, Expr, ForOfStatement,
  IfStatement, ImportDeclaration, ImportExpression, LogicalExpression, MemberExpression,
  NewExpression, Program, Span, Stmt, ThisExpression, UnaryExpression, UnaryOperator,
  VariableDeclaration, VariableDeclarator,
};

use super::{
  BoxJavascriptParserPlugin, JavascriptParserPlugin, JavascriptParserPluginHook,
  JavascriptParserPluginHooks,
};
use crate::{
  Atom,
  utils::eval::BasicEvaluatedExpression,
  visitors::{
    DestructuringAssignmentProperty, ExportDefaultDeclaration, ExportImport, ExportLocal,
    ExportedVariableInfo, ExpressionExpressionInfo, HookMemberExpression, JavascriptParser,
    PatternIdentifier,
  },
};

// Preserve registration order and check each concrete plugin's generated mask
// at compile time. Even unoptimized builds skip default hooks and their Option checks.
// Brackets insert always-enabled unit structs at their registration position.
macro_rules! define_builtin_plugins {
  ($( $( [ $($always:ident),+ ] )? $field:ident: $ty:ident ),+ $(,)?) => {
    #[derive(Default)]
    #[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
    pub(crate) struct BuiltinPlugins {
      $( pub(crate) $field: Option<super::$ty>, )+
    }

    macro_rules! dispatch_builtins {
      ($builtins:expr, $invoke:ident, $hook:ident, $method:ident, $args:tt) => {{
        $(
          $($(if const { super::$always::PARSER_HOOKS.contains(JavascriptParserPluginHook::$hook) } {
            let plugin = &super::$always;
            $invoke!(plugin, $method, $args);
          })+)?
          if const { super::$ty::PARSER_HOOKS.contains(JavascriptParserPluginHook::$hook) }
            && let Some(plugin) = &$builtins.$field
          {
            $invoke!(plugin, $method, $args);
          }
        )+
      }};
    }
  };
}

define_builtin_plugins! {
  [InitializeEvaluating, JavascriptMetaInfoPlugin, ConstPlugin, UseStrictPlugin]
  require_context_dependency: RequireContextDependencyParserPlugin,
  require_ensure_dependencies_block: RequireEnsureDependenciesBlockParserPlugin,
  [CompatibilityPlugin]
  esm_detection: ESMDetectionParserPlugin,
  import_meta_context_dependency: ImportMetaContextDependencyParserPlugin,
  import_meta: ImportMetaPlugin,
  import_meta_disabled: ImportMetaDisabledPlugin,
  esm_import_dependency: ESMImportDependencyParserPlugin,
  esm_export_dependency: ESMExportDependencyParserPlugin,
  amd_require_dependencies_block: AMDRequireDependenciesBlockParserPlugin,
  amd_define_dependency: AMDDefineDependencyParserPlugin,
  amd: AMDParserPlugin,
  common_js_imports: CommonJsImportsParserPlugin,
  common_js: CommonJsPlugin,
  common_js_exports: CommonJsExportsParserPlugin,
  node_stuff: NodeStuffPlugin,
  api: APIPlugin,
  import: ImportParserPlugin,
  worker: WorkerPlugin,
  override_strict: OverrideStrictPlugin,
  const_value: ConstValuePlugin,
  inner_graph: InnerGraphParserPlugin,
  side_effects: SideEffectsParserPlugin,
}

macro_rules! bail {
  ($plugin:ident, $method:ident, $args:tt) => {
    if let Some(result) = $plugin.$method $args {
      return Some(result);
    }
  };
}

macro_rules! notify {
  ($plugin:ident, $method:ident, $args:tt) => {
    $plugin.$method $args;
  };
}

macro_rules! dispatch {
  ($drive:ident, $invoke:ident, $hook:ident, $method:ident, $args:tt) => {{
    for plugin in $drive.plugins_for(JavascriptParserPluginHook::$hook) {
      $invoke!(plugin, $method, $args);
    }
    dispatch_builtins!($drive.builtins, $invoke, $hook, $method, $args);
  }};
}

const PLUGIN_BITMASK_BITS: usize = u64::BITS as usize;

/// Hooks that dispatch on a free (untagged, non-local) root identifier or `this`.
/// Any dynamic plugin implementing none of these cannot observe arbitrary free roots.
const FREE_ROOT_HOOKS: JavascriptParserPluginHooks = JavascriptParserPluginHooks::empty()
  .with(JavascriptParserPluginHook::CanRename)
  .with(JavascriptParserPluginHook::Member)
  .with(JavascriptParserPluginHook::MemberChain)
  .with(JavascriptParserPluginHook::UnhandledExpressionMemberChain)
  .with(JavascriptParserPluginHook::Call)
  .with(JavascriptParserPluginHook::CallMemberChain)
  .with(JavascriptParserPluginHook::MemberChainOfCallMemberChain)
  .with(JavascriptParserPluginHook::CallMemberChainOfCallMemberChain)
  .with(JavascriptParserPluginHook::Identifier)
  .with(JavascriptParserPluginHook::EvaluateIdentifier)
  .with(JavascriptParserPluginHook::EvaluateTypeof)
  .with(JavascriptParserPluginHook::Evaluate)
  .with(JavascriptParserPluginHook::Typeof)
  .with(JavascriptParserPluginHook::NewExpression)
  .with(JavascriptParserPluginHook::Assign)
  .with(JavascriptParserPluginHook::AssignMemberChain)
  .with(JavascriptParserPluginHook::This);

/// Precomputed set of free root names that active parser plugins can handle.
/// Allows the expression walker and evaluator to skip member-chain materialization,
/// `String` key construction, and plugin loops for common globals (`Math`, `Array`,
/// `Float32Array`, `console`, etc.) and non-top-level `this`.
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
struct FreeRootFilter {
  first_byte_mask: u128,
  roots: FxHashSet<Box<str>>,
  this_always_handled: bool,
  this_top_level_handled: bool,
  object_cjs_handled: bool,
}

impl FreeRootFilter {
  fn build(plugins: &[BoxJavascriptParserPlugin], builtins: &BuiltinPlugins) -> Option<Self> {
    let mut roots: FxHashSet<Box<str>> = FxHashSet::default();
    let mut this_always_handled = false;
    let mut this_top_level_handled = false;
    let mut object_cjs_handled = false;

    let mut insert_root = |root: &str, always_this: bool| {
      if root == "this" {
        if always_this {
          this_always_handled = true;
        } else {
          this_top_level_handled = true;
        }
      } else {
        roots.insert(root.into());
        if root == "import" {
          roots.insert("import.meta".into());
        }
      }
    };

    // Inspect dynamic plugins; fall back conservatively if an unknown plugin
    // implements any free-root hook.
    for plugin in plugins {
      if plugin.implemented_hooks().bits() & FREE_ROOT_HOOKS.bits() == 0 {
        continue;
      }
      let any = plugin.as_any();
      if let Some(define) = any.downcast_ref::<super::define_plugin::DefineParserPlugin>() {
        define.collect_free_roots(|r| insert_root(r, true));
      } else if let Some(provide) = any.downcast_ref::<super::provide_plugin::ProvideParserPlugin>()
      {
        provide.collect_free_roots(|r| insert_root(r, true));
      } else if any
        .downcast_ref::<super::hot_module_replacement_plugin::ModuleHotReplacementParserPlugin>()
        .is_some()
      {
        insert_root("module", false);
      } else if any
        .downcast_ref::<super::hot_module_replacement_plugin::ImportMetaHotReplacementParserPlugin>(
        )
        .is_some()
      {
        insert_root("import.meta", false);
      } else if any.downcast_ref::<super::URLPlugin>().is_some() {
        insert_root("URL", false);
      } else {
        return None;
      }
    }

    // Core evaluator (`String.raw`) and always-enabled built-ins.
    insert_root("String", false);
    insert_root("eval", false);
    insert_root("__resourceQuery", false);
    insert_root("__resourceFragment", false);
    insert_root("require", false);
    insert_root("exports", false);

    if builtins.require_context_dependency.is_some()
      || builtins.require_ensure_dependencies_block.is_some()
    {
      insert_root("require", false);
    }
    if builtins.esm_detection.is_some() {
      insert_root("exports", false);
      insert_root("define", false);
      insert_root("this", false);
    }
    if builtins.import_meta_context_dependency.is_some()
      || builtins.import_meta.is_some()
      || builtins.import_meta_disabled.is_some()
    {
      insert_root("import.meta", false);
    }
    if builtins.amd_require_dependencies_block.is_some()
      || builtins.amd_define_dependency.is_some()
      || builtins.amd.is_some()
    {
      insert_root("require", false);
      insert_root("requirejs", false);
      insert_root("define", false);
    }
    if builtins.common_js_imports.is_some() {
      insert_root("require", false);
      insert_root("module", false);
    }
    if builtins.common_js.is_some() {
      insert_root("module", false);
      insert_root("exports", false);
      insert_root("require", false);
      insert_root("arguments", false);
    }
    if builtins.common_js_exports.is_some() {
      insert_root("exports", false);
      insert_root("module", false);
      insert_root("this", false);
      object_cjs_handled = true;
    }
    if builtins.node_stuff.is_some() {
      insert_root("__dirname", false);
      insert_root("__filename", false);
      insert_root("global", false);
    }
    if builtins.api.is_some() {
      insert_root("require", false);
      insert_root("module", false);
      insert_root("System", false);
      super::api_plugin::collect_runtime_api_roots(|r| insert_root(r, false));
    }
    if let Some(worker) = &builtins.worker {
      worker.collect_free_roots(|r| insert_root(r, false));
    }

    let mut first_byte_mask = 0u128;
    for root in &roots {
      if let Some(&b) = root.as_bytes().first()
        && b < 128
      {
        first_byte_mask |= 1u128 << b;
      }
    }

    Some(Self {
      first_byte_mask,
      roots,
      this_always_handled,
      this_top_level_handled,
      object_cjs_handled,
    })
  }

  #[inline]
  fn is_handled(
    &self,
    root: &str,
    is_esm: bool,
    is_top_level_scope: bool,
    is_top_level_this: bool,
  ) -> bool {
    if root == "this" {
      return self.this_always_handled
        || (self.this_top_level_handled && (is_top_level_scope || is_top_level_this));
    }
    if root == "Object" && !is_esm && self.object_cjs_handled {
      return true;
    }
    let Some(&first) = root.as_bytes().first() else {
      return false;
    };
    if first < 128 && (self.first_byte_mask & (1u128 << first)) == 0 {
      return false;
    }
    self.roots.contains(root)
  }
}

// Keep typed array traversal: the pinned reflection compiler does not normalize const lengths.
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct JavaScriptParserPluginDrive {
  builtins: BuiltinPlugins,
  plugins: Vec<BoxJavascriptParserPlugin>,
  // Each bit stores whether the plugin at the same index implements the hook.
  // This keeps hook dispatch allocation-free for the common case while preserving plugin order.
  plugins_by_hook: [u64; JavascriptParserPluginHook::COUNT],
  free_root_filter: Option<FreeRootFilter>,
}

struct PluginBitmaskIter<'a> {
  plugins: &'a [BoxJavascriptParserPlugin],
  plugin_bitmask: u64,
}

impl<'a> Iterator for PluginBitmaskIter<'a> {
  type Item = &'a BoxJavascriptParserPlugin;

  fn next(&mut self) -> Option<Self::Item> {
    if self.plugin_bitmask != 0 {
      let idx = self.plugin_bitmask.trailing_zeros() as usize;
      self.plugin_bitmask &= self.plugin_bitmask - 1;
      return Some(unsafe { self.plugins.get_unchecked(idx) });
    }

    None
  }
}

impl JavaScriptParserPluginDrive {
  pub(crate) fn new(plugins: Vec<BoxJavascriptParserPlugin>, builtins: BuiltinPlugins) -> Self {
    assert!(
      plugins.len() <= PLUGIN_BITMASK_BITS,
      "JavaScript parser plugin bitmask supports at most {PLUGIN_BITMASK_BITS} parser plugins"
    );

    let mut plugins_by_hook = [0; JavascriptParserPluginHook::COUNT];

    for (idx, plugin) in plugins.iter().enumerate() {
      let plugin_bit = 1u64 << idx;
      let mut implemented_hooks = plugin.implemented_hooks().bits();

      while implemented_hooks != 0 {
        let hook_idx = implemented_hooks.trailing_zeros() as usize;
        implemented_hooks &= implemented_hooks - 1;

        plugins_by_hook[hook_idx] |= plugin_bit;
      }
    }

    let free_root_filter = FreeRootFilter::build(&plugins, &builtins);

    Self {
      builtins,
      plugins,
      plugins_by_hook,
      free_root_filter,
    }
  }

  #[inline]
  pub(crate) fn is_free_root_handled(
    &self,
    root: &str,
    is_esm: bool,
    is_top_level_scope: bool,
    is_top_level_this: bool,
  ) -> bool {
    match &self.free_root_filter {
      Some(filter) => filter.is_handled(root, is_esm, is_top_level_scope, is_top_level_this),
      None => true,
    }
  }

  #[inline]
  pub(crate) fn has_dynamic_hook(&self, hook: JavascriptParserPluginHook) -> bool {
    // SAFETY: `hook` is a valid `JavascriptParserPluginHook` discriminant within `0..COUNT`.
    unsafe { *self.plugins_by_hook.get_unchecked(hook as usize) != 0 }
  }

  #[inline]
  fn plugins_for(&self, hook: JavascriptParserPluginHook) -> PluginBitmaskIter<'_> {
    let hook_idx = hook as usize;
    PluginBitmaskIter {
      plugins: &self.plugins,
      plugin_bitmask: unsafe { *self.plugins_by_hook.get_unchecked(hook_idx) },
    }
  }
}

impl<'p: 'a, 'a> JavascriptParserPlugin<'p, 'a> for JavaScriptParserPluginDrive {
  fn top_level_await_expr(&self, parser: &mut JavascriptParser<'p>, expr: AwaitExpression) {
    dispatch!(
      self,
      notify,
      TopLevelAwaitExpr,
      top_level_await_expr,
      (parser, expr)
    );
  }

  fn top_level_for_of_await_stmt(&self, parser: &mut JavascriptParser<'p>, stmt: ForOfStatement) {
    dispatch!(
      self,
      notify,
      TopLevelForOfAwaitStmt,
      top_level_for_of_await_stmt,
      (parser, stmt)
    );
  }

  fn top_level_await_using_declaration(
    &self,
    parser: &mut JavascriptParser<'p>,
    decl: VariableDeclaration,
  ) {
    dispatch!(
      self,
      notify,
      TopLevelAwaitUsingDeclaration,
      top_level_await_using_declaration,
      (parser, decl)
    );
  }

  fn program(&self, parser: &mut JavascriptParser<'p>, ast: Program) -> Option<bool> {
    dispatch!(self, bail, Program, program, (parser, ast));
    None
  }

  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    dispatch!(self, bail, Finish, finish, (parser));
    None
  }

  fn block_pre_module_declaration(
    &self,
    parser: &mut JavascriptParser<'p>,
    decl: Stmt,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      BlockPreModuleDeclaration,
      block_pre_module_declaration,
      (parser, decl)
    );
    None
  }

  fn module_declaration(&self, parser: &mut JavascriptParser<'p>, decl: Stmt) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ModuleDeclaration,
      module_declaration,
      (parser, decl)
    );
    None
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: CallExpression,
    name: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, Call, call, (parser, expr, name));
    None
  }

  fn member(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, Member, member, (parser, expr, for_name));
    None
  }

  fn member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: HookMemberExpression,
    for_name: &str,
    members: &[Atom],
    members_optionals: &[bool],
    member_ranges: &[Span],
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      MemberChain,
      member_chain,
      (
        parser,
        expr,
        for_name,
        members,
        members_optionals,
        member_ranges
      )
    );
    None
  }

  fn call_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: CallExpression,
    for_name: &str,
    members: &[Atom],
    members_optionals: &[bool],
    member_ranges: &[Span],
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      CallMemberChain,
      call_member_chain,
      (
        parser,
        expr,
        for_name,
        members,
        members_optionals,
        member_ranges
      )
    );
    None
  }

  fn is_pure(&self, parser: &mut JavascriptParser<'p>, expr: Expr) -> Option<bool> {
    dispatch!(self, bail, IsPure, is_pure, (parser, expr));
    None
  }

  fn member_chain_of_call_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    member_expr: MemberExpression,
    callee_members: &[Atom],
    call_expr: CallExpression,
    members: &[Atom],
    member_ranges: &[Span],
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      MemberChainOfCallMemberChain,
      member_chain_of_call_member_chain,
      (
        parser,
        member_expr,
        callee_members,
        call_expr,
        members,
        member_ranges,
        for_name
      )
    );
    None
  }

  fn call_member_chain_of_call_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    callee_members: &[Atom],
    inner_call_expr: CallExpression,
    members: &[Atom],
    member_ranges: &[Span],
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      CallMemberChainOfCallMemberChain,
      call_member_chain_of_call_member_chain,
      (
        parser,
        call_expr,
        callee_members,
        inner_call_expr,
        members,
        member_ranges,
        for_name
      )
    );
    None
  }

  fn assign(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: AssignmentExpression,
    span: Span,
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, Assign, assign, (parser, expr, span, for_name));
    None
  }

  fn assign_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: AssignmentExpression,
    members: &[Atom],
    member_ranges: &[Span],
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      AssignMemberChain,
      assign_member_chain,
      (parser, expr, members, member_ranges, for_name)
    );
    None
  }

  fn r#typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    assert!(expr.operator(parser.ast.ast) == UnaryOperator::Typeof);
    dispatch!(self, bail, Typeof, r#typeof, (parser, expr, for_name));
    None
  }

  fn expression_logical_operator(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: LogicalExpression,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ExpressionLogicalOperator,
      expression_logical_operator,
      (parser, expr)
    );
    None
  }

  fn binary_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: BinaryExpression,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      BinaryExpression,
      binary_expression,
      (parser, expr)
    );
    None
  }

  fn statement(&self, parser: &mut JavascriptParser<'p>, stmt: Stmt) -> Option<bool> {
    dispatch!(self, bail, Statement, statement, (parser, stmt));
    None
  }

  fn unused_statement(&self, parser: &mut JavascriptParser<'p>, stmt: Stmt) -> Option<bool> {
    dispatch!(
      self,
      bail,
      UnusedStatement,
      unused_statement,
      (parser, stmt)
    );
    None
  }

  fn statement_if(&self, parser: &mut JavascriptParser<'p>, expr: IfStatement) -> Option<bool> {
    dispatch!(self, bail, StatementIf, statement_if, (parser, expr));
    None
  }

  fn declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: VariableDeclarator,
    stmt: VariableDeclaration,
  ) -> Option<bool> {
    dispatch!(self, bail, Declarator, declarator, (parser, expr, stmt));
    None
  }

  fn new_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: NewExpression,
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      NewExpression,
      new_expression,
      (parser, expr, for_name)
    );
    None
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    span: Span,
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, Identifier, identifier, (parser, span, for_name));
    None
  }

  fn class_extends_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    super_class: Expr,
    class: Class,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ClassExtendsExpression,
      class_extends_expression,
      (parser, super_class, class)
    );
    None
  }

  fn class_body_element(
    &self,
    parser: &mut JavascriptParser<'p>,
    member: ClassElement,
    class: Class,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ClassBodyElement,
      class_body_element,
      (parser, member, class)
    );
    None
  }

  fn class_body_value(
    &self,
    parser: &mut JavascriptParser<'p>,
    element: ClassElement,
    expr_span: Span,
    class: Class,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ClassBodyValue,
      class_body_value,
      (parser, element, expr_span, class)
    );
    None
  }

  fn this(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ThisExpression,
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, This, this, (parser, expr, for_name));
    None
  }

  fn evaluate(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: Expr,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    dispatch!(self, bail, Evaluate, evaluate, (parser, expr));
    None
  }

  fn evaluate_typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    dispatch!(
      self,
      bail,
      EvaluateTypeof,
      evaluate_typeof,
      (parser, expr, for_name)
    );
    None
  }

  fn evaluate_binary_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: BinaryExpression,
    left: &BasicEvaluatedExpression<'p>,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    dispatch!(
      self,
      bail,
      EvaluateBinaryExpression,
      evaluate_binary_expression,
      (parser, expr, left)
    );
    None
  }

  fn evaluate_call_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    name: &str,
    expr: CallExpression,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    dispatch!(
      self,
      bail,
      EvaluateCallExpression,
      evaluate_call_expression,
      (parser, name, expr)
    );
    None
  }

  fn evaluate_call_expression_member(
    &self,
    parser: &mut JavascriptParser<'p>,
    property: &str,
    expr: CallExpression,
    param: &BasicEvaluatedExpression<'p>,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    dispatch!(
      self,
      bail,
      EvaluateCallExpressionMember,
      evaluate_call_expression_member,
      (parser, property, expr, param)
    );
    None
  }

  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    member_expr_info: Option<&ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    dispatch!(
      self,
      bail,
      EvaluateIdentifier,
      evaluate_identifier,
      (parser, for_name, member_expr_info, start, end)
    );
    None
  }

  fn can_collect_destructuring_assignment_properties(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: Expr,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      CanCollectDestructuringAssignmentProperties,
      can_collect_destructuring_assignment_properties,
      (parser, expr)
    );
    None
  }

  fn pattern(
    &self,
    parser: &mut JavascriptParser<'p>,
    ident: PatternIdentifier,
    for_name: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, Pattern, pattern, (parser, ident, for_name));
    None
  }

  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      PreDeclarator,
      pre_declarator,
      (parser, declarator, declaration)
    );
    None
  }

  fn can_rename(&self, parser: &mut JavascriptParser<'p>, str: &str) -> Option<bool> {
    dispatch!(self, bail, CanRename, can_rename, (parser, str));
    None
  }

  fn rename(&self, parser: &mut JavascriptParser<'p>, expr: Expr, str: &str) -> Option<bool> {
    dispatch!(self, bail, Rename, rename, (parser, expr, str));
    None
  }

  fn pre_statement(&self, parser: &mut JavascriptParser<'p>, stmt: Stmt) -> Option<bool> {
    dispatch!(self, bail, PreStatement, pre_statement, (parser, stmt));
    None
  }

  fn block_pre_statement(&self, parser: &mut JavascriptParser<'p>, stmt: Stmt) -> Option<bool> {
    dispatch!(
      self,
      bail,
      BlockPreStatement,
      block_pre_statement,
      (parser, stmt)
    );
    None
  }

  fn import_call(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ImportExpression,
    import_then: Option<CallExpression>,
    members: Option<(&[Atom], bool /* is_call */)>,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ImportCall,
      import_call,
      (parser, expr, import_then, members)
    );
    None
  }

  fn meta_property(
    &self,
    parser: &mut JavascriptParser<'p>,
    root_name: &str,
    span: Span,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      MetaProperty,
      meta_property,
      (parser, root_name, span)
    );
    None
  }

  fn unhandled_expression_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    root_info: &ExportedVariableInfo,
    expr: HookMemberExpression,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      UnhandledExpressionMemberChain,
      unhandled_expression_member_chain,
      (parser, root_info, expr)
    );
    None
  }

  fn import(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ImportDeclaration,
    source: &str,
  ) -> Option<bool> {
    dispatch!(self, bail, Import, import, (parser, statement, source));
    None
  }

  fn import_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ImportDeclaration,
    source: &rspack_intern::Atom,
    export_name: Option<&Atom>,
    identifier_name: &Atom,
    identifier: swc_next_ecma_ast::BindingIdentifier,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ImportSpecifier,
      import_specifier,
      (
        parser,
        statement,
        source,
        export_name,
        identifier_name,
        identifier
      )
    );
    None
  }

  fn export_import(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportImport,
    source: &Atom,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ExportImport,
      export_import,
      (parser, statement, source)
    );
    None
  }

  fn export(&self, parser: &mut JavascriptParser<'p>, statement: ExportLocal) -> Option<bool> {
    dispatch!(self, bail, Export, export, (parser, statement));
    None
  }

  fn export_import_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportImport,
    source: &Atom,
    local_id: Option<&Atom>,
    export_name: Option<&Atom>,
    export_name_span: Option<Span>,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ExportImportSpecifier,
      export_import_specifier,
      (
        parser,
        statement,
        source,
        local_id,
        export_name,
        export_name_span
      )
    );
    None
  }

  fn export_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportLocal,
    local_id: &Atom,
    export_name: &Atom,
    export_name_span: Span,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ExportSpecifier,
      export_specifier,
      (parser, statement, local_id, export_name, export_name_span)
    );
    None
  }

  fn export_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportDefaultDeclaration,
    expr: ExportDefaultDeclarationKind,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ExportExpression,
      export_expression,
      (parser, statement, expr)
    );
    None
  }

  fn optional_chaining(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ChainExpression,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      OptionalChaining,
      optional_chaining,
      (parser, expr)
    );
    None
  }

  fn expression_conditional_operation(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ConditionalExpression,
  ) -> Option<bool> {
    dispatch!(
      self,
      bail,
      ExpressionConditionalOperation,
      expression_conditional_operation,
      (parser, expr)
    );
    None
  }

  fn import_meta_property_in_destructuring(
    &self,
    parser: &mut JavascriptParser<'p>,
    property: &DestructuringAssignmentProperty,
  ) -> Option<String> {
    dispatch!(
      self,
      bail,
      ImportMetaPropertyInDestructuring,
      import_meta_property_in_destructuring,
      (parser, property)
    );
    None
  }
}
