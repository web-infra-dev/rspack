use std::mem;

use rspack_util::SpanExt;
use swc_next_ecma_ast::{Expr, GetSpan, IdentifierReference};

use super::{JavascriptParser, member_property_to_atom};
use crate::{
  Atom, parser_plugin::MAX_EVALUATED_CONST_STRING_LEN, utils::eval::BasicEvaluatedExpression,
};

const MAX_PROPERTY_KEY_LEN: usize = 256;
const MAX_KEY_BINDINGS: u8 = 64;

pub(crate) struct EvaluatedPropertyKey {
  pub name: Atom,
  pub can_rewrite: bool,
}

impl<'parser> JavascriptParser<'parser> {
  /// Resolve the key with the normal evaluator. Any lexical read must stay in
  /// the source, even when its value is known (it may throw before initialization).
  pub(crate) fn evaluate_property_key(&mut self, expr: Expr) -> Option<EvaluatedPropertyKey> {
    if let Some(name) = member_property_to_atom(self.ast.ast, expr) {
      return Some(EvaluatedPropertyKey {
        name,
        can_rewrite: true,
      });
    }

    let previous = self.property_key_reads.replace(0);
    let value = self.evaluate_expression(expr);
    let can_rewrite = mem::replace(&mut self.property_key_reads, previous) == Some(0);
    if value.could_have_side_effects() || value.is_primitive_type() != Some(true) {
      return None;
    }
    let key = match value.bigint() {
      Some(bigint) => bigint.to_string(),
      None => value.as_string()?,
    };
    // Long keys can still guard a missing export even if we skip pruning.
    if !can_rewrite
      && key.len() > MAX_PROPERTY_KEY_LEN
      && self.dependencies_in_branch_guard.is_none()
    {
      return None;
    }
    Some(EvaluatedPropertyKey {
      name: Atom::from(key),
      can_rewrite,
    })
  }

  /// Follow symbols from the initializer's own scope. The budget is shared by
  /// the whole evaluation so cycles and branching chains of aliases are bounded.
  pub(super) fn evaluate_key_binding(
    &mut self,
    ident: IdentifierReference,
  ) -> Option<BasicEvaluatedExpression<'parser>> {
    let semantic = self.ast.semantic;
    let reference = semantic.reference(semantic.reference_of(ident.node_id())?);
    if reference.flags.is_uncertain() {
      return None;
    }
    let ast = self.ast.ast;
    let span = ident.span(ast);
    let Some(symbol) = reference.symbol else {
      return self.evaluate_free_identifier(ast.get_utf8(ident.name(ast)), span);
    };
    let reads = self.property_key_reads.as_mut()?;
    if *reads >= MAX_KEY_BINDINGS {
      return None;
    }
    *reads += 1;
    let init = *self.const_initializers.get(&symbol)?;
    let mut value = self.evaluate_expression(init);
    if !value.is_compile_time_value()
      || value.is_primitive_type() != Some(true)
      || value.could_have_side_effects()
      || (value.is_string() && value.string().len() > MAX_EVALUATED_CONST_STRING_LEN)
    {
      return None;
    }
    value.set_range(span.real_lo(), span.real_hi());
    Some(value)
  }
}
