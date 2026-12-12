use rspack_util::swc::AstSubRangeExt;
use rustc_hash::FxHashMap;
use swc_next_ecma_ast::{
  AssignmentExpression, AssignmentOperator, Ast, CallExpression, DeclData,
  ExportDefaultDeclarationKindData, Expr, ExprData, Function, IdentifierReference, JsxElementName,
  JsxElementNameData, JsxIdentifier, JsxMemberExpressionObject, JsxMemberExpressionObjectData,
  MemberExpression, PropertyDefinition, PropertyKeyData, SimpleAssignmentTarget,
  SimpleAssignmentTargetData, StaticBlock, Stmt, StmtData, SubRange, SymbolId, ThisExpression,
  UnaryOperator, Visit, VisitWith,
};
use swc_next_ecma_semantic::{NameResolution, scope::ScopeKind};

use super::{JavascriptParser, member_property_to_atom};
use crate::{Atom, visitors::dependency::ParsedJavaScriptAst};

#[derive(Debug, Clone, Copy)]
enum TopLevelFunction {
  Function(Function),
  Arrow,
}

#[derive(Debug, Default)]
pub(crate) struct ThisFreeExports {
  top_level_functions: Option<FxHashMap<Atom, TopLevelFunction>>,
  pending: Vec<(usize, Atom)>,
  common_js: CommonJsThisFreeExports,
}

/// CommonJS export assignments whose value is a this-free function.
///
/// A candidate is only a proposal. The final decision in
/// [`JavascriptParser::take_this_free_common_js_dependencies`] also requires
/// that the candidate is the only write to its export name.
#[derive(Debug, Default)]
struct CommonJsThisFreeExports {
  /// Dependency index and export name of each candidate assignment.
  candidates: Vec<(usize, Atom)>,
  /// An export write was seen that the final scan can not see, so no export
  /// of this module is this-free.
  unknown: bool,
}

struct ThisExpressionFinder<'a> {
  ast: &'a Ast<'a>,
  found: bool,
}

impl ThisExpressionFinder<'_> {
  fn check_jsx_this(&mut self, identifier: JsxIdentifier) {
    if self.ast.get_utf8(identifier.name(self.ast)) == "this" {
      self.found = true;
    }
  }
}

impl<'a> Visit<'a> for ThisExpressionFinder<'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast
  }

  fn visit_stmt(&mut self, node: Stmt) {
    if !self.found {
      node.visit_children_with(self);
    }
  }

  fn visit_expr(&mut self, node: Expr) {
    if !self.found {
      node.visit_children_with(self);
    }
  }

  fn visit_this_expression(&mut self, _node: ThisExpression) {
    self.found = true;
  }

  fn visit_jsx_element_name(&mut self, node: JsxElementName) {
    match self.ast.jsx_element_name_data(node) {
      JsxElementNameData::JsxIdentifier(identifier) => self.check_jsx_this(identifier),
      _ => node.visit_children_with(self),
    }
  }

  fn visit_jsx_member_expression_object(&mut self, node: JsxMemberExpressionObject) {
    match self.ast.jsx_member_expression_object_data(node) {
      JsxMemberExpressionObjectData::JsxIdentifier(identifier) => self.check_jsx_this(identifier),
      JsxMemberExpressionObjectData::JsxMemberExpression(_) => node.visit_children_with(self),
    }
  }

  fn visit_function(&mut self, _node: Function) {}

  fn visit_property_definition(&mut self, node: PropertyDefinition) {
    node.decorators(self.ast).visit_with(self);
    node.key(self.ast).visit_with(self);
  }

  fn visit_static_block(&mut self, _node: StaticBlock) {}
}

pub fn is_this_free_function(ast: &Ast, function: Function) -> bool {
  let mut finder = ThisExpressionFinder { ast, found: false };
  function.params(ast).visit_with(&mut finder);
  if !finder.found {
    function.body(ast).visit_with(&mut finder);
  }
  !finder.found
}

pub fn is_this_free_function_expression(ast: &Ast, expr: Expr) -> bool {
  match ast.expr_data(expr) {
    ExprData::ArrowFunctionExpression(_) => true,
    ExprData::Function(function) => is_this_free_function(ast, function),
    _ => false,
  }
}

fn collect_top_level_functions(
  ast: &Ast,
  statements: SubRange<Stmt>,
) -> FxHashMap<Atom, TopLevelFunction> {
  let mut functions = FxHashMap::default();
  for statement in ast.nodes(statements) {
    let declaration = match ast.stmt_data(statement) {
      StmtData::Declaration(declaration) => declaration,
      StmtData::ExportNamedDeclaration(export) => match export.declaration(ast) {
        Some(declaration) => declaration,
        None => continue,
      },
      StmtData::ExportDefaultDeclaration(export) => {
        if let ExportDefaultDeclarationKindData::Function(function) =
          ast.export_default_declaration_kind_data(export.declaration(ast))
          && let Some(id) = function.id(ast)
        {
          functions.insert(
            Atom::from(ast.get_utf8(id.name(ast))),
            TopLevelFunction::Function(function),
          );
        }
        continue;
      }
      _ => continue,
    };
    match ast.decl_data(declaration) {
      DeclData::Function(function) => {
        if let Some(id) = function.id(ast) {
          functions.insert(
            Atom::from(ast.get_utf8(id.name(ast))),
            TopLevelFunction::Function(function),
          );
        }
      }
      // `var` and `let` are accepted too: the semantic checks in
      // `this_free_top_level_symbol` reject any binding that is redeclared or
      // written after its declaration.
      DeclData::VariableDeclaration(variable) => {
        for declarator in ast.nodes(variable.declarators(ast)) {
          let Some(id) = declarator.id(ast).as_binding_identifier(ast) else {
            continue;
          };
          let Some(init) = declarator.init(ast) else {
            continue;
          };
          let function = match ast.expr_data(init) {
            ExprData::ArrowFunctionExpression(_) => TopLevelFunction::Arrow,
            ExprData::Function(function) => TopLevelFunction::Function(function),
            _ => continue,
          };
          functions.insert(Atom::from(ast.get_utf8(id.name(ast))), function);
        }
      }
      _ => {}
    }
  }
  functions
}

/// The symbol of the top-level binding `name` when the binding has exactly one
/// declaration and no write after it.
///
/// This rejects `var` redeclarations, Annex B block functions that share the
/// name, and every assignment form (`=`, compound assignments, `++`,
/// destructuring, and `for-in` or `for-of` heads).
fn unwritten_top_level_symbol(parsed: &ParsedJavaScriptAst, name: &str) -> Option<SymbolId> {
  let semantic = parsed.semantic;
  let root = semantic.scope_of(parsed.program.node_id())?;
  let symbol = semantic.binding(root, name.as_bytes())?;
  if semantic.declarations(symbol).len() != 1 || semantic.linked_symbols(symbol).nth(1).is_some() {
    return None;
  }
  let written = semantic
    .uses(symbol)
    .iter()
    .any(|reference| semantic.reference(*reference).flags.is_write());
  (!written).then_some(symbol)
}

/// Removes parentheses, TypeScript-only wrappers, and `a = b` chains, which
/// all evaluate to the value of the inner expression.
fn unwrap_value_expression(ast: &Ast, mut expr: Expr) -> Expr {
  loop {
    expr = match ast.expr_data(expr) {
      ExprData::ParenthesizedExpression(inner) => inner.expression(ast),
      ExprData::TsAsExpression(inner) => inner.expression(ast),
      ExprData::TsSatisfiesExpression(inner) => inner.expression(ast),
      ExprData::TsTypeAssertion(inner) => inner.expression(ast),
      ExprData::TsNonNullExpression(inner) => inner.expression(ast),
      ExprData::AssignmentExpression(assign)
        if assign.operator(ast) == AssignmentOperator::Assign =>
      {
        assign.right(ast)
      }
      _ => return expr,
    };
  }
}

/// Whether `expr` always evaluates to `undefined`, as in the
/// `exports.a = exports.b = void 0` header that TypeScript emits.
fn is_undefined_value(ast: &Ast, expr: Expr) -> bool {
  matches!(
    ast.expr_data(unwrap_value_expression(ast, expr)),
    ExprData::UnaryExpression(unary) if unary.operator(ast) == UnaryOperator::Void
  )
}

fn unwrap_simple_assignment_target(ast: &Ast, target: SimpleAssignmentTarget) -> Expr {
  let expr = match ast.simple_assignment_target_data(target) {
    SimpleAssignmentTargetData::IdentifierReference(identifier) => {
      Expr::IdentifierReference(identifier)
    }
    SimpleAssignmentTargetData::MemberExpression(member) => Expr::MemberExpression(member),
    SimpleAssignmentTargetData::TsAsExpression(inner) => inner.expression(ast),
    SimpleAssignmentTargetData::TsSatisfiesExpression(inner) => inner.expression(ast),
    SimpleAssignmentTargetData::TsTypeAssertion(inner) => inner.expression(ast),
    SimpleAssignmentTargetData::TsNonNullExpression(inner) => inner.expression(ast),
  };
  unwrap_value_expression(ast, expr)
}

fn static_member_name(ast: &Ast, member: MemberExpression) -> Option<Atom> {
  match ast.property_key_data(member.property(ast)) {
    PropertyKeyData::IdentifierName(name) if !member.computed(ast) => {
      Some(Atom::from(ast.get_utf8(name.name(ast))))
    }
    PropertyKeyData::Expr(expr) if member.computed(ast) => member_property_to_atom(ast, expr),
    _ => None,
  }
}

fn is_identifier_named(ast: &Ast, expr: Expr, name: &str) -> bool {
  matches!(
    ast.expr_data(unwrap_value_expression(ast, expr)),
    ExprData::IdentifierReference(identifier) if ast.get_utf8(identifier.name(ast)) == name
  )
}

/// Counts the writes to each property of a CommonJS exports object.
///
/// The scan is conservative. It treats every `exports` and `module`
/// identifier as the CommonJS one, even when a local binding shadows it, and it
/// treats every `this` as the exports object, because a function called as
/// `exports.fn()` receives the exports object as `this`.
struct CommonJsExportWriteScanner<'a> {
  ast: &'a Ast<'a>,
  writes: FxHashMap<Atom, usize>,
  /// A write to an unknown property, or a replacement of the whole exports
  /// object.
  unknown: bool,
}

impl CommonJsExportWriteScanner<'_> {
  /// `exports`, `module.exports`, `module[...]`, or `this`.
  fn is_exports_object(&self, expr: Expr) -> bool {
    let ast = self.ast;
    match ast.expr_data(unwrap_value_expression(ast, expr)) {
      ExprData::IdentifierReference(identifier) => ast.get_utf8(identifier.name(ast)) == "exports",
      ExprData::ThisExpression(_) => true,
      ExprData::MemberExpression(member) => self.is_module_exports(member),
      _ => false,
    }
  }

  /// `module.exports`, or `module[...]` with a key that is not known.
  fn is_module_exports(&self, member: MemberExpression) -> bool {
    is_identifier_named(self.ast, member.object(self.ast), "module")
      && static_member_name(self.ast, member).is_none_or(|name| name == "exports")
  }

  fn record_write(&mut self, name: Option<Atom>) {
    match name {
      Some(name) => *self.writes.entry(name).or_default() += 1,
      None => self.unknown = true,
    }
  }

  fn record_target_write(&mut self, target: Expr) {
    let ast = self.ast;
    match ast.expr_data(target) {
      ExprData::IdentifierReference(identifier) => {
        // `exports = ...` and `module = ...` change which object later
        // writes go to.
        let name = ast.get_utf8(identifier.name(ast));
        if name == "exports" || name == "module" {
          self.unknown = true;
        }
      }
      ExprData::MemberExpression(member) => {
        if self.is_module_exports(member) {
          // `module.exports = ...`
          self.unknown = true;
        } else if self.is_exports_object(member.object(ast)) {
          self.record_write(static_member_name(ast, member));
        }
      }
      _ => {}
    }
  }

  /// The export name that a call defines on an exports object:
  /// `Object.defineProperty(exports, "name", ...)`,
  /// `Reflect.defineProperty(exports, "name", ...)` and
  /// `exports.__defineGetter__("name", ...)`. Other `Object` and `Reflect`
  /// calls that receive an exports object can change any property.
  fn record_call_write(&mut self, call: CallExpression) {
    let ast = self.ast;
    let Some(callee) = unwrap_value_expression(ast, call.callee(ast)).as_member_expression(ast)
    else {
      return;
    };
    let arguments = call.arguments(ast);
    let argument = |index: usize| {
      arguments
        .get_node(ast, index)
        .and_then(|argument| argument.as_expr(ast))
    };
    let name_argument = |index: usize| {
      argument(index).and_then(|expr| match ast.expr_data(expr) {
        ExprData::StringLiteral(_) | ExprData::TemplateLiteral(_) | ExprData::NumericLiteral(_) => {
          member_property_to_atom(ast, expr)
        }
        _ => None,
      })
    };
    let method = static_member_name(ast, callee);
    let object = callee.object(ast);
    if is_identifier_named(ast, object, "Object") || is_identifier_named(ast, object, "Reflect") {
      let receives_exports = ast
        .nodes(arguments)
        .filter_map(|argument| argument.as_expr(ast))
        .any(|argument| self.is_exports_object(argument));
      if !receives_exports {
        return;
      }
      if method.as_deref() == Some("defineProperty")
        && argument(0).is_some_and(|target| self.is_exports_object(target))
      {
        self.record_write(name_argument(1));
      } else {
        self.unknown = true;
      }
    } else if self.is_exports_object(object)
      && matches!(
        method.as_deref(),
        Some("__defineGetter__" | "__defineSetter__")
      )
    {
      self.record_write(name_argument(0));
    }
  }
}

impl<'a> Visit<'a> for CommonJsExportWriteScanner<'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast
  }

  fn visit_assignment_expression(&mut self, node: AssignmentExpression) {
    let ast = self.ast;
    // A write of `undefined` is not counted. Calling `undefined` throws with
    // and without the `(0, fn)()` wrapper.
    if node.operator(ast) == AssignmentOperator::Assign
      && is_undefined_value(ast, node.right(ast))
      && let Some(target) = node.left(ast).as_simple_assignment_target(ast)
      && let Some(member) = unwrap_simple_assignment_target(ast, target).as_member_expression(ast)
      && !self.is_module_exports(member)
    {
      member.visit_children_with(self);
      node.right(ast).visit_with(self);
      return;
    }
    node.visit_children_with(self);
  }

  fn visit_simple_assignment_target(&mut self, node: SimpleAssignmentTarget) {
    self.record_target_write(unwrap_simple_assignment_target(self.ast, node));
    node.visit_children_with(self);
  }

  fn visit_call_expression(&mut self, node: CallExpression) {
    self.record_call_write(node);
    node.visit_children_with(self);
  }
}

impl JavascriptParser<'_> {
  /// The symbol of the top-level binding `name` when its value is always a
  /// function that does not use `this`.
  fn this_free_top_level_symbol(&mut self, name: &Atom) -> Option<SymbolId> {
    if self.active_synthetic_ast.is_some() {
      return None;
    }
    let parsed = self.ast;
    let ast = parsed.ast;
    let functions = self
      .this_free_exports
      .top_level_functions
      .get_or_insert_with(|| collect_top_level_functions(ast, parsed.program.body(ast)));
    let this_free = match functions.get(name) {
      Some(TopLevelFunction::Arrow) => true,
      Some(TopLevelFunction::Function(function)) => is_this_free_function(ast, *function),
      None => false,
    };
    if !this_free {
      return None;
    }
    unwritten_top_level_symbol(parsed, name)
  }

  pub(crate) fn is_this_free_top_level_function(&mut self, name: &Atom) -> bool {
    self.this_free_top_level_symbol(name).is_some()
  }

  /// Whether the value of `expr` is always a function that does not use
  /// `this`: an arrow function, a function expression without `this`, or a
  /// reference to such a top-level binding.
  pub(crate) fn is_this_free_value(&mut self, expr: Expr) -> bool {
    let ast = self.ast.ast;
    let expr = unwrap_value_expression(ast, expr);
    match ast.expr_data(expr) {
      ExprData::IdentifierReference(identifier) => self.is_this_free_reference(identifier),
      _ => is_this_free_function_expression(ast, expr),
    }
  }

  fn is_this_free_reference(&mut self, identifier: IdentifierReference) -> bool {
    if self.active_synthetic_ast.is_some() {
      return false;
    }
    let semantic = self.ast.semantic;
    let Some(reference) = semantic.reference_of(identifier.node_id()) else {
      return false;
    };
    let reference = semantic.reference(reference);
    let NameResolution::Resolved(symbol) = reference.resolution() else {
      return false;
    };
    // In a `with` body, the name can resolve to a property of the object.
    let mut scope = Some(reference.scope);
    while let Some(id) = scope {
      let info = semantic.scope(id);
      if info.kind == ScopeKind::With {
        return false;
      }
      scope = info.parent;
    }
    let name = Atom::from(self.ast.ast.get_utf8(identifier.name(self.ast.ast)));
    self.this_free_top_level_symbol(&name) == Some(symbol)
  }

  /// Records a CommonJS export assignment whose value is this-free. Call it
  /// just before the parser adds the `CommonJsExportsDependency`.
  pub(crate) fn record_this_free_common_js_export(&mut self, name: Atom) {
    if self.active_synthetic_ast.is_some() || self.collecting_dependencies_for_block.is_some() {
      // The final scan reads only the module AST, and block dependencies
      // are stored apart from the module dependencies.
      self.this_free_exports.common_js.unknown = true;
      return;
    }
    let index = self.next_dependency_idx();
    self
      .this_free_exports
      .common_js
      .candidates
      .push((index, name));
  }

  /// Marks an export write that the final scan can not see.
  pub(crate) fn record_unknown_common_js_export_write(&mut self) {
    if self.active_synthetic_ast.is_some() {
      self.this_free_exports.common_js.unknown = true;
    }
  }

  /// The indexes of the candidate dependencies whose export is this-free.
  ///
  /// A candidate is accepted only when the module keeps its CommonJS exports
  /// analysis, has no direct `eval`, and the candidate is the only write to
  /// its export name.
  pub(crate) fn take_this_free_common_js_dependencies(&mut self) -> Vec<(usize, Atom)> {
    let state = std::mem::take(&mut self.this_free_exports.common_js);
    if state.candidates.is_empty()
      || state.unknown
      || self.parser_exports_state != Some(true)
      || self.build_info.has_direct_eval
    {
      return Vec::new();
    }
    let parsed = self.ast;
    let mut scanner = CommonJsExportWriteScanner {
      ast: parsed.ast,
      writes: FxHashMap::default(),
      unknown: false,
    };
    parsed.program.visit_with(&mut scanner);
    if scanner.unknown {
      return Vec::new();
    }
    state
      .candidates
      .into_iter()
      .filter(|(_, name)| scanner.writes.get(name) == Some(&1))
      .collect()
  }

  pub(crate) fn record_next_this_free_dependency(&mut self, binding: Atom) {
    let index = self.next_dependency_idx();
    self.this_free_exports.pending.push((index, binding));
  }

  pub(crate) fn take_mutated_this_free_dependencies(&mut self) -> Vec<usize> {
    let pending = std::mem::take(&mut self.this_free_exports.pending);
    let build_info = &self.build_info;
    pending
      .into_iter()
      .filter(|(_, binding)| {
        build_info.has_direct_eval || build_info.mutated_bindings.contains(binding)
      })
      .map(|(index, _)| index)
      .collect()
  }
}
