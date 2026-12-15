//! Binding-aware global transforms for consumers that emit edits during a later walk.
//! A plan borrows no AST storage. Use it only with the unchanged tree that produced it.
//! Payloads are supplied by the host (for example a literal or an import request).

use rustc_hash::FxHashMap;
use swc_next_ecma_ast::{Ast, Expr, ExprData, NodeId, NodeKindData, Span, UnaryOperator};
use swc_next_ecma_semantic::Semantic;

/// Literal substitutions in expression slots. Unsupported uses require the
/// caller's general transform, so a partially matched plan is never published.
#[derive(Debug)]
pub struct DefinePlugin<T> {
    roots: FxHashMap<String, Vec<(String, T)>>,
}

impl<T> Default for DefinePlugin<T> {
    fn default() -> Self {
        Self {
            roots: FxHashMap::default(),
        }
    }
}

impl<T> DefinePlugin<T> {
    /// Register a global name or a static dotted path in plugin order.
    pub fn define(&mut self, path: &str, value: T) {
        let root = path.split('.').next().unwrap_or_default();
        self.roots
            .entry(root.to_owned())
            .or_default()
            .push((path.to_owned(), value));
    }

    pub fn contains_root(&self, name: &str) -> bool {
        self.roots.contains_key(name)
    }

    pub fn start<'a>(&'a self, ast: &Ast<'_>, semantic: &Semantic<'_>) -> DefineScan<'a, T> {
        let mut scan = DefineScan {
            pending: FxHashMap::default(),
            replacements: FxHashMap::default(),
        };
        for entry in semantic.iter_references() {
            let r = entry.reference;
            if r.symbol.is_none()
                && let Some(rules) = self.roots.get(ast.get_utf8(r.name))
            {
                scan.pending.insert(r.node, rules.as_slice());
            }
        }
        scan
    }
}

/// Feed this during an existing flat node scan. No parent table is required.
pub struct DefineScan<'a, T> {
    pending: FxHashMap<NodeId, &'a [(String, T)]>,
    replacements: FxHashMap<NodeId, &'a T>,
}

impl<'a, T> DefineScan<'a, T> {
    pub fn is_complete(&self) -> bool {
        self.pending.is_empty()
    }

    /// Only accept operands for which replacing an entire read with a literal
    /// preserves the grammar. Exclude shorthand keys, directives, member bases,
    /// call targets, assignments, and aliases of a prefix of a dotted rule.
    pub fn visit(&mut self, ast: &Ast<'_>, node: NodeKindData) {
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
        loop {
            match ast.expr_data(base) {
                ExprData::IdentifierReference(_) => break,
                ExprData::MemberExpression(m) if !m.optional(ast) && !m.computed(ast) => {
                    base = m.object(ast)
                }
                _ => return,
            }
        }
        let Some(rules) = self.pending.get(&base.node_id()) else {
            return;
        };
        'rule: for (path, value) in *rules {
            let mut object = expr;
            let mut parts = path.rsplit('.');
            while object != base {
                let ExprData::MemberExpression(m) = ast.expr_data(object) else {
                    return;
                };
                let Some(id) = m.property(ast).as_identifier_name(ast) else {
                    return;
                };
                if parts.next() != Some(ast.get_utf8(id.name(ast))) {
                    continue 'rule;
                }
                object = m.object(ast);
            }
            if parts.next().is_some() && parts.next().is_none() {
                self.replacements.insert(expr.node_id(), value);
                self.pending.remove(&base.node_id());
                break;
            }
        }
    }

    pub fn finish(self) -> Option<FxHashMap<NodeId, &'a T>> {
        self.pending.is_empty().then_some(self.replacements)
    }
}

/// One possible injection site for a free identifier. The host decides whether
/// the use is reachable and whether the module initializer must be retained.
#[derive(Debug)]
pub struct Injection<T> {
    pub span: Span,
    pub request: T,
}

/// Collect simple global imports in source order. The callback lets a host
/// reuse its configuration map and apply precedence without copying it.
pub struct ProvidePlugin;

impl ProvidePlugin {
    pub fn plan<T>(
        ast: &Ast<'_>,
        semantic: &Semantic<'_>,
        mut lookup: impl FnMut(&str) -> Option<T>,
    ) -> Vec<Injection<T>> {
        let mut sites = Vec::new();
        for entry in semantic.iter_references() {
            let r = entry.reference;
            if r.symbol.is_none()
                && let Some(request) = lookup(ast.get_utf8(r.name))
            {
                sites.push(Injection {
                    span: ast.span(r.node),
                    request,
                });
            }
        }
        sites.sort_unstable_by_key(|site| site.span.start);
        sites
    }
}
