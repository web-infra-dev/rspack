use std::collections::BTreeMap;

use rspack_util::swc::AstSubRangeExt;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use swc_next_ecma_ast::{
  ExprData, GetSpan, IdentifierReference, NodeKindData, SourceType, Span, Stmt, SymbolId,
  VariableKind,
};

use super::JavascriptParser;

#[derive(Default)]
pub(super) struct LocalBooleans {
  bindings: FxHashMap<SymbolId, LocalBoolean>,
  dead_branches: BTreeMap<u32, u32>,
  has_untracked_writes: Option<bool>,
}

struct LocalBoolean {
  value: bool,
  initialized_at: u32,
  writes: SmallVec<[Span; 1]>,
}

impl JavascriptParser<'_> {
  pub(crate) fn can_track_local_booleans(&self) -> bool {
    self.compiler_options.optimization.inline_exports
      && self.active_synthetic_ast.is_none()
      && self.ast.ast.source_type() == SourceType::Module
      && self.local_booleans.has_untracked_writes != Some(true)
  }

  pub(crate) fn disable_local_boolean_folding(&mut self) {
    self.local_booleans.has_untracked_writes = Some(true);
  }

  /// Records direct declarations after walking them in a module or function body.
  /// A later statement in the same execution scope must pass the initializer.
  pub(super) fn record_local_booleans(&mut self, statement: Stmt) {
    let ast = self.ast.ast;
    let NodeKindData::VariableDeclaration(declaration) = ast.kind_data(statement.node_id()) else {
      return;
    };
    let kind = declaration.kind(ast);
    if !matches!(
      kind,
      VariableKind::Const | VariableKind::Let | VariableKind::Var
    ) || (kind == VariableKind::Const && self.is_top_level_scope())
    {
      return;
    }

    let semantic = self.ast.semantic;
    for declarator in ast.nodes(declaration.declarators(ast)) {
      let Some(binding) = declarator.id(ast).as_binding_identifier(ast) else {
        continue;
      };
      let Some(initializer) = declarator.init(ast) else {
        continue;
      };
      let ExprData::BooleanLiteral(literal) = ast.expr_data(initializer) else {
        continue;
      };
      let Some(symbol) = semantic.symbol_of(binding.node_id()) else {
        continue;
      };
      if semantic.declarations(symbol).len() != 1 {
        continue;
      }

      // A direct eval can mutate a binding without a write in the semantic
      // reference table. Conservatively bail out on any reference to eval.
      if *self
        .local_booleans
        .has_untracked_writes
        .get_or_insert_with(|| {
          semantic
            .iter_references()
            .any(|entry| ast.get_utf8(entry.reference.name) == "eval")
        })
      {
        return;
      }

      let writes = semantic
        .uses(symbol)
        .iter()
        .map(|id| semantic.reference(*id))
        .filter(|reference| reference.flags.is_write())
        .map(|reference| ast.span(reference.node))
        .collect();
      self.local_booleans.bindings.insert(
        symbol,
        LocalBoolean {
          value: literal.value(ast),
          initialized_at: declaration.span(ast).end,
          writes,
        },
      );
    }
  }

  pub(crate) fn record_local_boolean_dead_branch(&mut self, span: Span) {
    if self.active_synthetic_ast.is_none() && !self.local_booleans.bindings.is_empty() {
      self
        .local_booleans
        .dead_branches
        .insert(span.start, span.end);
    }
  }

  pub(super) fn evaluate_local_boolean(&mut self, identifier: IdentifierReference) -> Option<bool> {
    let facts = &mut self.local_booleans;
    if facts.bindings.is_empty()
      || self.active_synthetic_ast.is_some()
      || self.build_info.has_direct_eval
    {
      return None;
    }

    let semantic = self.ast.semantic;
    let reference = semantic.reference(semantic.reference_of(identifier.node_id())?);
    if !reference.flags.is_read_only() || reference.flags.is_uncertain() {
      return None;
    }
    let symbol = reference.symbol?;
    let binding = facts.bindings.get_mut(&symbol)?;
    let declaration_scope = semantic.scope(semantic.scope_of_symbol(symbol));
    if semantic.scope(reference.scope).hoist_target != declaration_scope.hoist_target
      || identifier.span(self.ast.ast).start < binding.initialized_at
    {
      return None;
    }

    // Writes in already pruned branches cannot run. Keep every other write,
    // including writes in closures and ones encountered later in the walk.
    binding.writes.retain(|span| {
      !facts
        .dead_branches
        .range(..=span.start)
        .next_back()
        .is_some_and(|(_, end)| *end >= span.end)
    });
    binding.writes.is_empty().then_some(binding.value)
  }
}
