use rspack_util::swc::AstSubRangeExt;
use swc_next_ecma_ast::{
  Ast, BinaryOperator, Expr, ExprData, GetSpan, IdentifierReference, LogicalOperator,
  UnaryOperator, Visit, VisitWith,
};

use super::{JavascriptParser, member_property_to_atom};
use crate::{
  Atom,
  utils::eval::{BasicEvaluatedExpression, eval_lit_expr},
  visitors::ParsedJavaScriptAst,
};

const MAX_PROPERTY_KEY_LEN: usize = 256;
const MAX_KEY_EXPRESSION_NODES: u8 = 64;

struct BindingFinder<'a> {
  ast: &'a ParsedJavaScriptAst<'a>,
  found: bool,
}

impl<'a> Visit<'a> for BindingFinder<'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast.ast
  }

  fn visit_expr(&mut self, expr: Expr) {
    if !self.found {
      expr.visit_children_with(self);
    }
  }

  fn visit_identifier_reference(&mut self, ident: IdentifierReference) {
    let semantic = self.ast.semantic;
    self.found |= semantic.reference_of(ident.node_id()).is_none_or(|id| {
      let reference = semantic.reference(id);
      reference.symbol.is_some() || reference.flags.is_uncertain()
    });
  }
}

impl<'parser> JavascriptParser<'parser> {
  /// Only fold a key out of the source when doing so cannot erase a lexical read.
  pub(crate) fn evaluate_static_property_key(&mut self, expr: Expr) -> Option<Atom> {
    if let Some(key) = member_property_to_atom(self.ast.ast, expr) {
      return Some(key);
    }
    let mut bindings = BindingFinder {
      ast: self.ast,
      found: false,
    };
    expr.visit_with(&mut bindings);
    if bindings.found {
      return None;
    }
    let value = self.evaluate_expression(expr);
    if value.could_have_side_effects() || value.is_primitive_type() != Some(true) {
      return None;
    }
    value.as_string().map(Atom::from)
  }

  pub(crate) fn tracks_import_properties(&self) -> bool {
    self.last_esm_import_order != 0
      && self.active_synthetic_ast.is_none()
      && (self.compiler_options.optimization.used_exports.is_enable()
        || self.dependencies_in_branch_guard.is_some())
  }

  /// A computed key can identify an export without being safe to replace in the source.
  /// In particular, reading a const before initialization must still throw.
  pub(crate) fn evaluate_tree_shaking_key(&mut self, expr: Expr) -> Option<Atom> {
    if !self.tracks_import_properties() {
      return None;
    }
    let mut remaining = MAX_KEY_EXPRESSION_NODES;
    let value = self.property_key_value(expr, &mut remaining)?;
    let key = match value.bigint() {
      Some(bigint) => bigint.to_string(),
      None => value.as_string()?,
    };
    (key.len() <= MAX_PROPERTY_KEY_LEN).then(|| Atom::from(key))
  }

  /// Use the binding at each reference, even when an initializer comes from an outer scope.
  /// One budget for the entire expression bounds cycles and repeated expansion of aliases.
  fn property_key_value(
    &mut self,
    expr: Expr,
    remaining: &mut u8,
  ) -> Option<BasicEvaluatedExpression<'parser>> {
    *remaining = remaining.checked_sub(1)?;
    let ast = self.ast.ast;
    let mut result = BasicEvaluatedExpression::new();
    let mut child = |expr| self.property_key_value(expr, remaining);
    match ast.expr_data(expr) {
      ExprData::IdentifierReference(ident) => {
        let semantic = self.ast.semantic;
        let reference = semantic.reference(semantic.reference_of(ident.node_id())?);
        if reference.flags.is_uncertain() {
          return None;
        }
        if let Some(symbol) = reference.symbol {
          return self.property_key_value(*self.const_initializers.get(&symbol)?, remaining);
        }
        result = self.evaluate_free_identifier(ast.get_utf8(ident.name(ast)), ident.span(ast))?;
        if result.could_have_side_effects() || !result.is_compile_time_value() {
          return None;
        }
      }
      ExprData::UnaryExpression(expr) => {
        let value = child(expr.argument(ast))?;
        match expr.operator(ast) {
          UnaryOperator::LogicalNot => result.set_bool(!value.as_bool()?),
          UnaryOperator::Positive => result.set_number(value.as_number()?),
          UnaryOperator::Negate => result.set_number(-value.as_number()?),
          UnaryOperator::BitwiseNot => result.set_number(!value.as_int()? as f64),
          _ => return None,
        }
      }
      ExprData::BinaryExpression(expr) => {
        let left = child(expr.left(ast))?;
        let right = child(expr.right(ast))?;
        match expr.operator(ast) {
          BinaryOperator::Add if left.is_number() && right.is_number() => {
            result.set_number(left.number() + right.number());
          }
          BinaryOperator::Add if left.is_string() || right.is_string() => {
            result.set_string(left.as_string()? + &right.as_string()?);
          }
          BinaryOperator::StrictEqual => result.set_bool(left.compare_compile_time_value(&right)),
          BinaryOperator::StrictNotEqual => {
            result.set_bool(!left.compare_compile_time_value(&right))
          }
          _ => return None,
        }
      }
      ExprData::ConditionalExpression(expr) => {
        let test = child(expr.test(ast))?.as_bool()?;
        return child(if test {
          expr.consequent(ast)
        } else {
          expr.alternate(ast)
        });
      }
      ExprData::LogicalExpression(expr) => {
        let left = child(expr.left(ast))?;
        let use_right = match expr.operator(ast) {
          LogicalOperator::And => left.as_bool()?,
          LogicalOperator::Or => !left.as_bool()?,
          LogicalOperator::NullishCoalescing => left.is_null() || left.is_undefined(),
        };
        return if use_right {
          child(expr.right(ast))
        } else {
          Some(left)
        };
      }
      ExprData::TemplateLiteral(template) => {
        let mut value = String::new();
        let mut expressions = ast.nodes(template.expressions(ast));
        for part in ast.nodes(template.quasis(ast)) {
          if part.is_cooked_undefined(ast) {
            return None;
          }
          value.push_str(ast.get_wtf8(part.cooked(ast)).as_str()?);
          if let Some(expr) = expressions.next() {
            value.push_str(&child(expr)?.as_string()?);
          }
          if value.len() > MAX_PROPERTY_KEY_LEN {
            return None;
          }
        }
        result.set_string(value);
      }
      _ => result = eval_lit_expr(ast, expr)?,
    }
    (result.is_primitive_type() == Some(true)
      && (!result.is_string() || result.string().len() <= MAX_PROPERTY_KEY_LEN))
      .then_some(result)
  }
}
