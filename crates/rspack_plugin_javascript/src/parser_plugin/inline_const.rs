use rspack_cacheable::cacheable;
use rspack_core::EvaluatedInlinableValue;
use rspack_util::{SpanExt, ryu_js, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  Ast, BindingIdentifier, BindingPattern, BindingPatternData, Decl, DeclData,
  ExportDefaultDeclarationKindData, Expr, ExprData, Function, FunctionType, GetSpan, NodeKindData,
  ScopeId, StmtData, SymbolId, VariableDeclaration, VariableDeclarator, VariableKind,
};
use swc_next_ecma_semantic::{Semantic, SymbolFlags};

use super::JavascriptParserPlugin;
use crate::{
  Atom,
  utils::eval::{
    BasicEvaluatedExpression, evaluate_to_boolean, evaluate_to_null, evaluate_to_number,
    evaluate_to_string, evaluate_to_undefined,
  },
  visitors::{JavascriptParser, TagInfoData, scope_info::VariableInfoFlags},
};

pub const INLINABLE_CONST_TAG: &str = "inlinable const";

const MAX_LOCAL_CONST_STRING_LEN: usize = 256;

#[derive(Debug, Clone)]
pub struct ConstValueData {
  pub value: ConstValue,
  pub evaluated: Option<EvaluatedInlinableValue>,
  pub symbol: Option<SymbolId>,
  pub init_hi: u32,
}

#[cacheable]
#[derive(Debug, Clone)]
pub enum ConstValue {
  NoInlinable,
  Inlinable(EvaluatedInlinableValue),
}

impl ConstValue {
  pub fn as_inlinable(&self) -> Option<&EvaluatedInlinableValue> {
    match self {
      ConstValue::Inlinable(v) => Some(v),
      _ => None,
    }
  }
}

#[derive(Default)]
pub struct ConstValuePlugin {
  inline: bool,
}

impl ConstValuePlugin {
  pub fn new(inline: bool) -> Self {
    Self { inline }
  }
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ConstValuePlugin {
  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&crate::visitors::ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if for_name != INLINABLE_CONST_TAG {
      return None;
    }
    let tag_id = parser.current_tag_info?;
    let (evaluated, symbol, init_hi) = {
      let data = parser.get_tag_data_by_id::<ConstValueData>(tag_id, INLINABLE_CONST_TAG)?;
      (data.evaluated.clone()?, data.symbol, data.init_hi)
    };
    let ref_scope = parser.definitions_db.semantic_context.scope;
    if !is_valid_const_access(parser, symbol, init_hi, start, ref_scope) {
      return None;
    }
    Some(match evaluated {
      EvaluatedInlinableValue::Null => evaluate_to_null(start, end),
      EvaluatedInlinableValue::Undefined => evaluate_to_undefined(start, end),
      EvaluatedInlinableValue::Boolean(v) => evaluate_to_boolean(v, start, end),
      EvaluatedInlinableValue::Number(v) => evaluate_to_number(v, start, end),
      EvaluatedInlinableValue::String(v) => evaluate_to_string(v.to_string(), start, end),
    })
  }

  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    if parser.active_synthetic_ast.is_some() {
      return None;
    }
    let ast = parser.ast.ast;
    if !matches!(declaration.kind(ast), VariableKind::Const) {
      return None;
    }
    let init = declarator.init(ast)?;
    let pattern = declarator.id(ast);

    if parser.is_top_level_scope() {
      if let Some(name) = pattern.as_binding_identifier(ast) {
        let symbol = parser.ast.semantic.symbol_of(name.node_id());
        let init_hi = init.span(ast).real_hi();
        let evaluated = if self.inline {
          eval_const_init(parser, init, true)
        } else {
          None
        };
        let value = if let Some(v) = &evaluated
          && is_short_inlinable_value(v)
        {
          ConstValue::Inlinable(v.clone())
        } else {
          ConstValue::NoInlinable
        };
        tag_const_identifier(
          parser,
          name,
          ConstValueData {
            value,
            evaluated,
            symbol,
            init_hi,
          },
        );
      } else {
        tag_const_pattern(parser, pattern);
      }
      return None;
    }

    if !self.inline {
      return None;
    }

    let name = pattern.as_binding_identifier(ast)?;
    if !can_const_init_evaluate(parser, init, false, 8) {
      return None;
    }
    let semantic = parser.ast.semantic;
    let symbol_id = semantic.symbol_of(name.node_id())?;
    let uses = semantic.uses(symbol_id);
    if uses.is_empty() || semantic.declarations(symbol_id).len() != 1 {
      return None;
    }
    let symbol_scope = semantic.scope_of_symbol(symbol_id);
    if matches!(
      ast.kind_data(semantic.scope(symbol_scope).node),
      NodeKindData::SwitchStatement(_)
    ) {
      return None;
    }
    if uses.iter().any(|&r| semantic.reference(r).flags.is_write()) {
      return None;
    }
    let evaluated = eval_const_init(parser, init, false)?;
    let init_hi = init.span(ast).real_hi();
    tag_const_identifier(
      parser,
      name,
      ConstValueData {
        value: ConstValue::NoInlinable,
        evaluated: Some(evaluated),
        symbol: Some(symbol_id),
        init_hi,
      },
    );
    None
  }
}

#[inline]
fn eval_const_init(
  parser: &mut JavascriptParser<'_>,
  expr: Expr,
  is_top_level: bool,
) -> Option<EvaluatedInlinableValue> {
  let ast = parser.ast.ast;
  match ast.expr_data(expr) {
    ExprData::StringLiteral(s) => {
      if let Some(val) = ast.get_wtf8(s.value(ast)).as_str() {
        (val.len() <= MAX_LOCAL_CONST_STRING_LEN)
          .then(|| EvaluatedInlinableValue::new_string(val.into()))
      } else {
        let eval_expr = parser.evaluate_expression(expr);
        to_local_evaluated_value(&eval_expr)
      }
    }
    ExprData::NumericLiteral(n) => Some(EvaluatedInlinableValue::new_number(n.value(ast))),
    ExprData::BooleanLiteral(b) => Some(EvaluatedInlinableValue::new_boolean(b.value(ast))),
    ExprData::NullLiteral(_) => Some(EvaluatedInlinableValue::new_null()),
    _ => {
      if !can_const_init_evaluate(parser, expr, is_top_level, 8) {
        return None;
      }
      let eval_expr = parser.evaluate_expression(expr);
      to_local_evaluated_value(&eval_expr)
    }
  }
}

fn can_const_init_evaluate(
  parser: &JavascriptParser<'_>,
  expr: Expr,
  is_top_level: bool,
  depth: u8,
) -> bool {
  if depth == 0 {
    return is_top_level;
  }
  let ast = parser.ast.ast;
  match ast.expr_data(expr) {
    ExprData::StringLiteral(_)
    | ExprData::NumericLiteral(_)
    | ExprData::BooleanLiteral(_)
    | ExprData::NullLiteral(_) => true,
    ExprData::IdentifierReference(ident) => {
      let name = ast.get_utf8(ident.name(ast));
      if name == "undefined" {
        return true;
      }
      let semantic = parser.ast.semantic;
      match semantic
        .reference_of(ident.node_id())
        .and_then(|r| semantic.reference(r).symbol)
      {
        Some(sym) => parser.definitions_db.symbol_metadata_state(sym).is_some(),
        None => true,
      }
    }
    ExprData::UnaryExpression(u) => {
      can_const_init_evaluate(parser, u.argument(ast), is_top_level, depth - 1)
    }
    ExprData::BinaryExpression(b) => {
      can_const_init_evaluate(parser, b.left(ast), is_top_level, depth - 1)
        && can_const_init_evaluate(parser, b.right(ast), is_top_level, depth - 1)
    }
    ExprData::LogicalExpression(l) => {
      can_const_init_evaluate(parser, l.left(ast), is_top_level, depth - 1)
    }
    ExprData::ConditionalExpression(c) => {
      can_const_init_evaluate(parser, c.test(ast), is_top_level, depth - 1)
    }
    ExprData::TemplateLiteral(t) => ast
      .nodes(t.expressions(ast))
      .all(|e| can_const_init_evaluate(parser, e, is_top_level, depth - 1)),
    ExprData::TaggedTemplateExpression(_) => true,
    ExprData::ArrayExpression(_)
    | ExprData::CallExpression(_)
    | ExprData::ChainExpression(_)
    | ExprData::MemberExpression(_) => is_top_level,
    _ => false,
  }
}

fn tag_const_identifier(
  parser: &mut JavascriptParser,
  ident: BindingIdentifier,
  data: ConstValueData,
) {
  let ast = parser.ast.ast;
  let name_str = ast.get_utf8(ident.name(ast));
  if data.evaluated.is_some()
    && data
      .symbol
      .is_some_and(|sym| !parser.ast.semantic.uses(sym).is_empty())
  {
    parser.definitions_db.record_const_member_name(name_str);
  }
  let name = Atom::from(name_str);
  let resolution = parser.definitions_db.resolve_binding(parser.ast, ident);
  parser.tag_variable_resolved(
    name,
    INLINABLE_CONST_TAG,
    Some(TagInfoData::into_any(data)),
    VariableInfoFlags::NORMAL,
    resolution,
  );
}

fn tag_const_pattern(parser: &mut JavascriptParser, pattern: BindingPattern) {
  let ast = parser.ast.ast;
  match ast.binding_pattern_data(pattern) {
    BindingPatternData::BindingIdentifier(identifier) => {
      tag_const_identifier(
        parser,
        identifier,
        ConstValueData {
          value: ConstValue::NoInlinable,
          evaluated: None,
          symbol: parser.ast.semantic.symbol_of(identifier.node_id()),
          init_hi: 0,
        },
      );
    }
    BindingPatternData::ArrayPattern(array) => {
      for elem in ast.optional_nodes(array.elements(ast)).flatten() {
        tag_const_pattern(parser, elem);
      }
      if let Some(rest) = array.rest(ast) {
        tag_const_pattern(parser, rest.argument(ast));
      }
    }
    BindingPatternData::AssignmentPattern(assignment) => {
      tag_const_pattern(parser, assignment.left(ast));
    }
    BindingPatternData::ObjectPattern(object) => {
      for property in ast.nodes(object.properties(ast)) {
        tag_const_pattern(parser, property.value(ast));
      }
      if let Some(rest) = object.rest(ast) {
        tag_const_pattern(parser, rest.argument(ast));
      }
    }
    BindingPatternData::BindingRestElement(rest) => {
      tag_const_pattern(parser, rest.argument(ast));
    }
    BindingPatternData::SimpleAssignmentTarget(_) => {}
  }
}

pub(crate) fn is_valid_const_access(
  parser: &JavascriptParser<'_>,
  symbol: Option<SymbolId>,
  init_hi: u32,
  ref_lo: u32,
  ref_scope: ScopeId,
) -> bool {
  if parser.active_synthetic_ast.is_some() {
    return false;
  }
  let Some(symbol_id) = symbol else {
    return false;
  };
  if ref_lo < init_hi {
    return false;
  }
  let ast = parser.ast.ast;
  let semantic = parser.ast.semantic;
  let decl_scope = semantic.scope_of_symbol(symbol_id);
  if !semantic.scope(ref_scope).flags.strict
    && decl_scope != semantic.scope(ref_scope).hoist_target
    && parser.source.contains("eval")
  {
    return false;
  }
  let mut cur = ref_scope;
  while cur != decl_scope {
    if let NodeKindData::Function(func) = ast.kind_data(semantic.scope(cur).node)
      && func.function_type(ast) == FunctionType::FunctionDeclaration
      && (decl_scope != ScopeId::MODULE
        || !is_top_level_const_safe_for_hoisted_fn(parser, func, init_hi))
    {
      return false;
    }
    let Some(parent) = semantic.scope(cur).parent else {
      return false;
    };
    cur = parent;
  }
  true
}

fn is_hoisted_function_exported(ast: &Ast<'_>, semantic: &Semantic<'_>, func: Function) -> bool {
  let Some(fn_id) = func.id(ast) else {
    return true;
  };
  let Some(fn_sym) = semantic.symbol_of(fn_id.node_id()) else {
    return true;
  };
  if semantic
    .symbol(fn_sym)
    .flags
    .contains(SymbolFlags::EXPORTED)
  {
    return true;
  }
  semantic.uses(fn_sym).iter().any(|&ref_id| {
    matches!(
      ast.kind_data(semantic.reference(ref_id).node),
      NodeKindData::IdentifierName(_)
    )
  })
}

fn is_pure_top_level_decl(parser: &JavascriptParser<'_>, decl: Decl, init_hi: u32) -> bool {
  let ast = parser.ast.ast;
  match ast.decl_data(decl) {
    DeclData::Function(_)
    | DeclData::TsInterfaceDeclaration(_)
    | DeclData::TsTypeAliasDeclaration(_) => true,
    DeclData::VariableDeclaration(var_decl) => {
      for declarator in ast.nodes(var_decl.declarators(ast)) {
        if declarator.span(ast).real_lo() >= init_hi {
          break;
        }
        let Some(ident) = declarator.id(ast).as_binding_identifier(ast) else {
          return false;
        };
        if let Some(init) = declarator.init(ast) {
          let is_literal_or_fn = matches!(
            ast.expr_data(init),
            ExprData::StringLiteral(_)
              | ExprData::NumericLiteral(_)
              | ExprData::BigIntLiteral(_)
              | ExprData::BooleanLiteral(_)
              | ExprData::NullLiteral(_)
              | ExprData::RegExpLiteral(_)
              | ExprData::Function(_)
              | ExprData::ArrowFunctionExpression(_)
          );
          if is_literal_or_fn {
            continue;
          }
          let is_evaluated_const = parser
            .ast
            .semantic
            .symbol_of(ident.node_id())
            .and_then(|sym| parser.definitions_db.symbol_metadata_state(sym))
            .and_then(|state| {
              parser.get_variable_tag_data::<ConstValueData>(state, INLINABLE_CONST_TAG)
            })
            .is_some_and(|data| data.evaluated.is_some());
          if !is_evaluated_const {
            return false;
          }
        }
      }
      true
    }
    _ => false,
  }
}

fn is_top_level_const_safe_for_hoisted_fn(
  parser: &JavascriptParser<'_>,
  func: Function,
  init_hi: u32,
) -> bool {
  let ast = parser.ast.ast;
  let mut has_import = false;
  for stmt in ast.nodes(ast.root_program().body(ast)) {
    if stmt.span(ast).real_lo() >= init_hi {
      break;
    }
    match ast.stmt_data(stmt) {
      StmtData::ImportDeclaration(_) | StmtData::ExportAllDeclaration(_) => {
        has_import = true;
      }
      StmtData::ExportNamedDeclaration(export) => {
        if export.source(ast).is_some() {
          has_import = true;
        }
        if let Some(decl) = export.declaration(ast)
          && !is_pure_top_level_decl(parser, decl, init_hi)
        {
          return false;
        }
      }
      StmtData::ExportDefaultDeclaration(export) => {
        if !matches!(
          ast.export_default_declaration_kind_data(export.declaration(ast)),
          ExportDefaultDeclarationKindData::Function(_)
        ) {
          return false;
        }
      }
      StmtData::Declaration(decl) => {
        if !is_pure_top_level_decl(parser, decl, init_hi) {
          return false;
        }
      }
      StmtData::EmptyStatement(_) | StmtData::TsNamespaceExportDeclaration(_) => {}
      _ => return false,
    }
  }
  !(has_import && is_hoisted_function_exported(ast, parser.ast.semantic, func))
}

fn to_local_evaluated_value(
  evaluated: &BasicEvaluatedExpression,
) -> Option<EvaluatedInlinableValue> {
  if evaluated.could_have_side_effects() {
    return None;
  }
  if evaluated.is_bool() {
    Some(EvaluatedInlinableValue::new_boolean(evaluated.bool()))
  } else if evaluated.is_number() {
    Some(EvaluatedInlinableValue::new_number(evaluated.number()))
  } else if evaluated.is_string()
    && let str = evaluated.string()
    && str.len() <= MAX_LOCAL_CONST_STRING_LEN
  {
    Some(EvaluatedInlinableValue::new_string(str.into()))
  } else if evaluated.is_null() {
    Some(EvaluatedInlinableValue::new_null())
  } else if evaluated.is_undefined() {
    Some(EvaluatedInlinableValue::new_undefined())
  } else {
    None
  }
}

fn is_short_inlinable_value(value: &EvaluatedInlinableValue) -> bool {
  match value {
    EvaluatedInlinableValue::Boolean(_)
    | EvaluatedInlinableValue::Null
    | EvaluatedInlinableValue::Undefined => true,
    EvaluatedInlinableValue::Number(num) => {
      ryu_js::format_number_literal(&mut ryu_js::Buffer::new(), *num).len()
        <= EvaluatedInlinableValue::SHORT_SIZE
    }
    EvaluatedInlinableValue::String(str) => str.len() <= EvaluatedInlinableValue::SHORT_SIZE,
  }
}

pub(super) fn to_evaluated_inlinable_value(
  evaluated: &BasicEvaluatedExpression,
) -> Option<EvaluatedInlinableValue> {
  to_local_evaluated_value(evaluated).filter(is_short_inlinable_value)
}
