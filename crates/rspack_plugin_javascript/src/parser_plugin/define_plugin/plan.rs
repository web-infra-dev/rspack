use std::sync::Arc;

use rspack_core::BuildInfo;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use swc_next_ecma_ast::{Ast, Expr, ExprData, NodeId, NodeKindData, UnaryOperator};

use super::walk_data::{DefineLiteral, DefineRecord, DefineTable};

pub(crate) type LiteralPlan = FxHashMap<NodeId, Arc<DefineLiteral>>;

impl DefineTable {
  pub(super) fn supports_literal_plan(&self) -> bool {
    self.objects.is_empty()
      && self.typeof_expressions.is_empty()
      && self.expressions.values().all(|record| {
        // Meta properties, this, and bundler intrinsics have separate hooks.
        let root = record.name.split('.').next().unwrap_or_default();
        record.literal.is_some()
          && !matches!(
            root,
            "import" | "this" | "require" | "module" | "exports" | "undefined" | "NaN" | "Infinity"
          )
          && !root.starts_with("__webpack")
          && !root.starts_with("__rspack")
      })
  }

  pub(crate) fn has_literal_root(&self, name: &str) -> bool {
    // Registration already indexes both bare identifiers and dotted prefixes.
    self.can_plan_literals && self.rename_roots.contains_key(name)
  }

  pub(crate) fn literal_scan(&self) -> Option<LiteralScan<'_>> {
    self.can_plan_literals.then(|| LiteralScan {
      table: self,
      pending: FxHashSet::default(),
      matched: Vec::new(),
      path: String::new(),
    })
  }
}

/// Account for every free root before skipping the Define walk. A write,
/// shorthand, alias or other unsupported use leaves a pending reference and
/// sends the entire module through the normal text replacement path.
pub(crate) struct LiteralScan<'a> {
  table: &'a DefineTable,
  pending: FxHashSet<NodeId>,
  matched: Vec<(NodeId, &'a DefineRecord)>,
  path: String,
}

impl LiteralScan<'_> {
  pub(crate) fn reference(&mut self, node: NodeId, name: &str) {
    if self.table.has_literal_root(name) {
      self.pending.insert(node);
    }
  }

  pub(crate) fn has_pending(&self) -> bool {
    !self.pending.is_empty()
  }

  // Only these expression slots can be replaced with a literal token
  // without changing the surrounding grammar.
  pub(crate) fn visit(&mut self, ast: &Ast<'_>, node: NodeKindData) {
    if self.pending.is_empty() {
      return;
    }
    match node {
      NodeKindData::IfStatement(n) => self.operand(ast, n.test(ast)),
      NodeKindData::WhileStatement(n) => self.operand(ast, n.test(ast)),
      NodeKindData::ForStatement(n) => {
        if let Some(e) = n.test(ast) {
          self.operand(ast, e);
        }
      }
      NodeKindData::SwitchStatement(n) => self.operand(ast, n.discriminant(ast)),
      NodeKindData::SwitchCase(n) => {
        if let Some(e) = n.test(ast) {
          self.operand(ast, e);
        }
      }
      NodeKindData::VariableDeclarator(n) => {
        if let Some(e) = n.init(ast) {
          self.operand(ast, e);
        }
      }
      NodeKindData::ReturnStatement(n) => {
        if let Some(e) = n.argument(ast) {
          self.operand(ast, e);
        }
      }
      NodeKindData::UnaryExpression(n) if n.operator(ast) != UnaryOperator::Delete => {
        self.operand(ast, n.argument(ast))
      }
      NodeKindData::BinaryExpression(n) => {
        self.operand(ast, n.left(ast));
        self.operand(ast, n.right(ast));
      }
      NodeKindData::LogicalExpression(n) => {
        self.operand(ast, n.left(ast));
        self.operand(ast, n.right(ast));
      }
      NodeKindData::ConditionalExpression(n) => {
        self.operand(ast, n.test(ast));
        self.operand(ast, n.consequent(ast));
        self.operand(ast, n.alternate(ast));
      }
      _ => {}
    }
  }

  fn operand(&mut self, ast: &Ast<'_>, expr: Expr) {
    let mut base = expr;
    let mut members = SmallVec::<[&str; 4]>::new();
    let root = loop {
      match ast.expr_data(base) {
        ExprData::IdentifierReference(id) => break ast.get_utf8(id.name(ast)),
        ExprData::MemberExpression(member) if !member.optional(ast) && !member.computed(ast) => {
          let Some(id) = member.property(ast).as_identifier_name(ast) else {
            return;
          };
          members.push(ast.get_utf8(id.name(ast)));
          base = member.object(ast);
        }
        _ => return,
      }
    };
    if !self.pending.contains(&base.node_id()) {
      return;
    }
    let name = if members.is_empty() {
      root
    } else {
      // Use decoded identifiers so escapes, comments and spaces in the
      // member chain are handled exactly like the dependency walk.
      self.path.clear();
      self.path.push_str(root);
      for part in members.into_iter().rev() {
        self.path.push('.');
        self.path.push_str(part);
      }
      self.path.as_str()
    };
    if let Some(record) = self.table.expressions.get(name) {
      self.pending.remove(&base.node_id());
      self.matched.push((expr.node_id(), record));
    }
  }

  pub(crate) fn finish(self, build_info: &mut BuildInfo) -> Option<LiteralPlan> {
    if self.has_pending() {
      return None;
    }
    let mut plan = LiteralPlan::with_capacity_and_hasher(self.matched.len(), Default::default());
    for (node, record) in self.matched {
      self.table.add_value_dependency(build_info, &record.name);
      plan.insert(node, Arc::clone(record.literal.as_ref()?));
    }
    Some(plan)
  }
}
