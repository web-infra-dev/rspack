use std::mem;

use swc_next_ecma_ast::{Expr, ExprData};

use super::JavascriptParser;
use crate::{Atom, utils::eval::BasicEvaluatedExpression};

/// Evaluating an expression can only make the key less certain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PropertyKeyKind {
  /// Safe to replace in the source.
  Static,
  /// Known name, but keep the original expression and runtime membership test.
  Preserve,
  /// A call or coercion can change at runtime and cannot identify a specific export.
  Runtime,
}

impl PropertyKeyKind {
  // Calls (including implicit array coercion) can dispatch to user code.
  pub(crate) fn may_call_user_code(data: ExprData) -> bool {
    matches!(
      data,
      ExprData::CallExpression(_)
        | ExprData::ChainExpression(_)
        | ExprData::TaggedTemplateExpression(_)
        | ExprData::ArrayExpression(_)
        | ExprData::NewExpression(_)
    )
  }
}

pub(crate) struct EvaluatedPropertyKey {
  pub name: Atom,
  pub kind: PropertyKeyKind,
}

impl<'parser> JavascriptParser<'parser> {
  pub(crate) fn evaluate_key_expression(
    &mut self,
    expr: Expr,
  ) -> Option<(BasicEvaluatedExpression<'parser>, PropertyKeyKind)> {
    let previous = self.property_key_kind.replace(PropertyKeyKind::Static);
    let value = self.evaluating(expr);
    let kind =
      mem::replace(&mut self.property_key_kind, previous).expect("key evaluation is active");
    Some((value?, kind))
  }

  pub(crate) fn evaluate_property_key(&mut self, expr: Expr) -> Option<EvaluatedPropertyKey> {
    let (value, kind) = self.evaluate_key_expression(expr)?;
    if value.could_have_side_effects() || value.is_primitive_type() != Some(true) {
      return None;
    }
    // BigInt keys are useful for usage analysis. Do not feed them into the
    // static `in` replacement, which can hide a missing or invalid receiver.
    let (key, kind) = match value.bigint() {
      Some(bigint) => (bigint.to_string(), kind.max(PropertyKeyKind::Preserve)),
      None => (value.as_string()?, kind),
    };
    Some(EvaluatedPropertyKey {
      name: Atom::from(key),
      kind,
    })
  }
}
