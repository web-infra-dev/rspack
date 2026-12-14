use std::mem;

use rspack_util::SpanExt;
use swc_next_ecma_ast::{Ast, Expr, ExprData, GetSpan};

use super::JavascriptParser;
use crate::{Atom, utils::eval::BasicEvaluatedExpression};

const KEY_EVALUATION_BUDGET: usize = 4096;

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

pub(crate) struct KeyEvaluation {
  pub kind: PropertyKeyKind,
  remaining: Option<usize>,
  allow_runtime: bool,
}

impl KeyEvaluation {
  pub(crate) fn charge(&mut self, bytes: usize) -> Option<()> {
    if let Some(remaining) = &mut self.remaining {
      if bytes > *remaining {
        *remaining = 0;
        self.kind = PropertyKeyKind::Runtime;
        return None;
      }
      *remaining -= bytes;
    }
    Some(())
  }

  pub(super) fn enter(&mut self, ast: &Ast<'_>, expr: Expr, data: ExprData) -> Option<()> {
    // Calls and implicit array coercion can dispatch to user code.
    if matches!(
      data,
      ExprData::CallExpression(_)
        | ExprData::ChainExpression(_)
        | ExprData::TaggedTemplateExpression(_)
        | ExprData::ArrayExpression(_)
        | ExprData::NewExpression(_)
    ) {
      self.kind = PropertyKeyKind::Runtime;
      if !self.allow_runtime {
        return None;
      }
    }
    // Bound the input before descending into a speculative expression.
    if self.remaining.is_some() {
      let span = expr.span(ast);
      self.charge((span.real_hi() - span.real_lo()) as usize)?;
    }
    Some(())
  }
}

pub(crate) struct EvaluatedPropertyKey {
  pub name: Atom,
  pub kind: PropertyKeyKind,
}

impl<'parser> JavascriptParser<'parser> {
  // The evaluator flattens addition chains. Charge each intermediate string
  // here, including prefixes that never reach the top-level evaluator.
  pub(crate) fn concat_evaluated_strings(&mut self, parts: &[&str]) -> Option<String> {
    if let Some(state) = &mut self.key_evaluation {
      state.charge(parts.iter().map(|p| p.len()).sum())?;
    }
    Some(parts.concat())
  }

  pub(crate) fn evaluate_key_expression(
    &mut self,
    expr: Expr,
    inline: bool,
    import_meta: bool,
  ) -> Option<(BasicEvaluatedExpression<'parser>, PropertyKeyKind)> {
    let previous = self.key_evaluation.replace(KeyEvaluation {
      kind: PropertyKeyKind::Static,
      remaining: (!inline).then_some(KEY_EVALUATION_BUDGET),
      // Only existing module requests and import.meta need runtime name hints.
      allow_runtime: inline || import_meta,
    });
    let value = self.evaluating(expr);
    let state = mem::replace(&mut self.key_evaluation, previous).expect("key evaluation is active");
    Some((value?, state.kind))
  }

  pub(crate) fn evaluate_property_key(
    &mut self,
    expr: Expr,
    import_meta: bool,
  ) -> Option<EvaluatedPropertyKey> {
    let (value, kind) = self.evaluate_key_expression(expr, false, import_meta)?;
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
