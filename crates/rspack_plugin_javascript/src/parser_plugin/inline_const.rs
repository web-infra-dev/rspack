use rspack_cacheable::cacheable;
use rspack_core::EvaluatedInlinableValue;
use rspack_util::{SpanExt, ryu_js, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  BindingIdentifier, BindingPattern, BindingPatternData, Expr, ExprData, GetSpan, NodeKindData,
  ScopeId, SymbolId, VariableDeclaration, VariableDeclarator, VariableKind,
};
use swc_next_ecma_semantic::{Semantic, scope::ScopeKind};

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
    if for_name != INLINABLE_CONST_TAG || parser.active_synthetic_ast.is_some() {
      return None;
    }
    let tag_id = parser.current_tag_info?;
    let (inlinable, evaluated, symbol, init_hi) = {
      let data = parser.get_tag_data_by_id::<ConstValueData>(tag_id, INLINABLE_CONST_TAG)?;
      (
        data.value.as_inlinable().cloned(),
        data.evaluated.clone(),
        data.symbol,
        data.init_hi,
      )
    };
    let ref_scope = parser.definitions_db.semantic_context.scope;
    let value = if is_same_function_scope(parser.ast.semantic, symbol, ref_scope) {
      if start < init_hi {
        return None;
      }
      evaluated?
    } else {
      inlinable?
    };
    Some(match value {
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

    let Some(name) = pattern.as_binding_identifier(ast) else {
      if parser.is_top_level_scope() {
        tag_const_pattern(parser, pattern);
      }
      return None;
    };

    let semantic = parser.ast.semantic;
    let symbol = semantic.symbol_of(name.node_id());
    let in_switch = symbol.is_some_and(|sym| {
      matches!(
        ast.kind_data(semantic.scope(semantic.scope_of_symbol(sym)).node),
        NodeKindData::SwitchStatement(_)
      )
    });

    if parser.is_top_level_scope() {
      let init_hi = init.span(ast).real_hi();
      let evaluated = if self.inline && !in_switch {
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
      return None;
    }

    if !self.inline || in_switch || !can_const_init_evaluate(parser, init, false, 8) {
      return None;
    }

    let symbol_id = symbol?;
    let uses = semantic.uses(symbol_id);
    if uses.is_empty() || semantic.declarations(symbol_id).len() != 1 {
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
        && can_const_init_evaluate(parser, l.right(ast), is_top_level, depth - 1)
    }
    ExprData::ConditionalExpression(c) => {
      can_const_init_evaluate(parser, c.test(ast), is_top_level, depth - 1)
        && can_const_init_evaluate(parser, c.consequent(ast), is_top_level, depth - 1)
        && can_const_init_evaluate(parser, c.alternate(ast), is_top_level, depth - 1)
    }
    ExprData::TemplateLiteral(t) => ast
      .nodes(t.expressions(ast))
      .all(|e| can_const_init_evaluate(parser, e, is_top_level, depth - 1)),
    ExprData::TaggedTemplateExpression(_)
    | ExprData::ArrayExpression(_)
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
  let name = Atom::from(ast.get_utf8(ident.name(ast)));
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

#[inline]
pub(crate) fn is_same_function_scope(
  semantic: &Semantic<'_>,
  symbol: Option<SymbolId>,
  ref_scope: ScopeId,
) -> bool {
  let Some(symbol_id) = symbol else {
    return false;
  };
  let decl_scope = semantic.scope_of_symbol(symbol_id);
  let mut cur = ref_scope;
  while cur != decl_scope {
    if semantic.scope(cur).kind != ScopeKind::Block {
      return false;
    }
    let Some(parent) = semantic.scope(cur).parent else {
      return false;
    };
    cur = parent;
  }
  true
}

#[inline]
pub(crate) fn is_same_function_const_access(
  parser: &JavascriptParser<'_>,
  symbol: Option<SymbolId>,
  init_hi: u32,
  ref_lo: u32,
  ref_scope: ScopeId,
) -> bool {
  parser.active_synthetic_ast.is_none()
    && ref_lo >= init_hi
    && is_same_function_scope(parser.ast.semantic, symbol, ref_scope)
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
