//! Copy only supported nodes into the chunk arena. Handles and string offsets
//! are local to their owner, even for syntactically identical expressions.
use rspack_error::{Result, error};
use rspack_util::swc::AstSubRangeExt;
use swc_next_allocator::wtf8::Wtf8;
use swc_next_ecma_ast::*;

use super::plan::{AstEditPlan, Edit, Names};

const DUMMY: Span = Span { start: 0, end: 0 };

pub(super) fn wrap(out: &mut Ast<'_>, stmts: Vec<Stmt>) {
  let text = out.add_wtf8(Wtf8::from_str("use strict"));
  let raw = out.add_utf8("\"use strict\"");
  let value = out.add_utf8("use strict");
  let literal = out.string_literal(DUMMY, text, raw);
  let strict = out.directive(DUMMY, literal, value);
  let directives = out.add_sub_range([strict]);
  let list = out.add_sub_range(stmts);
  let body = out.function_body(DUMMY, directives, list);
  let params = out.formal_parameters(
    DUMMY,
    SubRange::empty(),
    None,
    FormalParameterKind::FormalParameters,
  );
  let function = out.expr_function(
    DUMMY,
    FunctionType::FunctionExpression,
    None,
    None,
    None,
    params,
    None,
    body,
    false,
    false,
  );
  let call = out.expr_call_expression(DUMMY, function, None, SubRange::empty(), false, false);
  let stmt = out.stmt_expression_statement(DUMMY, call);
  let list = out.add_sub_range([stmt]);
  let root = out.program(DUMMY, SubRange::empty(), list, None);
  out.set_root_program(root);
}

pub(super) fn append(
  src: &Ast<'_>,
  out: &mut Ast<'_>,
  names: &Names,
  edits: AstEditPlan,
  body: &mut Vec<Stmt>,
) -> Result<()> {
  let root = src.root_program();
  let mut importer = Importer {
    src,
    out,
    names,
    edits,
  };
  importer.check_directives(root.directives(src))?;
  for stmt in src.nodes(root.body(src)) {
    match src.stmt_data(stmt) {
      StmtData::ImportDeclaration(_) => continue,
      StmtData::ExportNamedDeclaration(d) => {
        if let Some(decl) = d.declaration(src) {
          body.push(importer.decl(decl)?)
        }
      }
      StmtData::ExportDefaultDeclaration(d) => {
        match src.export_default_declaration_kind_data(d.declaration(src)) {
          ExportDefaultDeclarationKindData::Expr(expr) => {
            let expr = importer.expr(expr)?;
            let name = importer.out.add_utf8(
              names
                .default
                .as_deref()
                .ok_or_else(|| error!("missing default binding"))?,
            );
            let pat = importer.out.binding_pattern_binding_identifier(DUMMY, name);
            let decl = importer
              .out
              .variable_declarator(DUMMY, pat, None, Some(expr), false);
            let list = importer.out.add_sub_range([decl]);
            body.push(importer.out.stmt_decl_variable_declaration(
              DUMMY,
              VariableKind::Const,
              list,
              false,
            ));
          }
          ExportDefaultDeclarationKindData::Function(f) => body.push(importer.function(f)?),
          _ => return Err(error!("unsupported default declaration")),
        }
      }
      _ => body.push(importer.stmt(stmt)?),
    }
  }
  if !importer.edits.is_empty() {
    return Err(error!("unapplied or overlapping dependency edits"));
  }
  Ok(())
}

struct Importer<'i, 's, 'd> {
  src: &'i Ast<'s>,
  out: &'i mut Ast<'d>,
  names: &'i Names,
  edits: AstEditPlan,
}
impl Importer<'_, '_, '_> {
  fn check_directives(&self, dirs: SubRange<Directive>) -> Result<()> {
    if self
      .src
      .nodes(dirs)
      .any(|d| self.src.get_utf8(d.value(self.src)) != "use strict")
    {
      return Err(error!("unsupported directive"));
    }
    Ok(())
  }
  fn ident(&mut self, node: NodeId, name: AstUtf8) -> AstUtf8 {
    let text = self
      .names
      .nodes
      .get(&node.raw())
      .map_or_else(|| self.src.get_utf8(name), |s| s.as_ref());
    self.out.add_utf8(text)
  }
  fn list(&mut self, body: SubRange<Stmt>) -> Result<SubRange<Stmt>> {
    let nodes = self
      .src
      .nodes(body)
      .map(|item| self.stmt(item))
      .collect::<Result<Vec<_>>>()?;
    Ok(self.out.add_sub_range(nodes))
  }
  fn stmt(&mut self, stmt: Stmt) -> Result<Stmt> {
    let a = self.src;
    if let Some(edit) = self.edits.remove(&stmt.node_id().raw()) {
      return match edit {
        Edit::EmptyBlock => Ok(self.out.stmt_block_statement(DUMMY, SubRange::empty())),
        _ => Err(error!("expression edit on statement")),
      };
    }
    Ok(match a.stmt_data(stmt) {
      StmtData::Declaration(d) => self.decl(d)?,
      StmtData::ExpressionStatement(s) => {
        let e = self.expr(s.expression(a))?;
        self.out.stmt_expression_statement(DUMMY, e)
      }
      StmtData::BlockStatement(b) => {
        let list = self.list(b.body(a))?;
        self.out.stmt_block_statement(DUMMY, list)
      }
      StmtData::IfStatement(s) => {
        let test = self.expr(s.test(a))?;
        let yes = self.stmt(s.consequent(a))?;
        let no = s.alternate(a).map(|n| self.stmt(n)).transpose()?;
        self.out.stmt_if_statement(DUMMY, test, yes, no)
      }
      StmtData::ReturnStatement(s) => {
        let expr = s.argument(a).map(|n| self.expr(n)).transpose()?;
        self.out.stmt_return_statement(DUMMY, expr)
      }
      StmtData::ThrowStatement(s) => {
        let expr = self.expr(s.argument(a))?;
        self.out.stmt_throw_statement(DUMMY, expr)
      }
      StmtData::EmptyStatement(_) => self.out.stmt_empty_statement(DUMMY),
      _ => {
        return Err(error!(
          "unsupported statement {:?}",
          a.node_kind(stmt.node_id())
        ));
      }
    })
  }
  fn decl(&mut self, decl: Decl) -> Result<Stmt> {
    let a = self.src;
    match a.decl_data(decl) {
      DeclData::VariableDeclaration(v) => {
        let mut list = vec![];
        for d in a.nodes(v.declarators(a)) {
          let id = d
            .id(a)
            .as_binding_identifier(a)
            .ok_or_else(|| error!("destructuring declaration"))?;
          let name = self.ident(id.node_id(), id.name(a));
          let pat = self.out.binding_pattern_binding_identifier(DUMMY, name);
          let init = d.init(a).map(|n| self.expr(n)).transpose()?;
          list.push(self.out.variable_declarator(DUMMY, pat, None, init, false));
        }
        let list = self.out.add_sub_range(list);
        Ok(
          self
            .out
            .stmt_decl_variable_declaration(DUMMY, v.kind(a), list, false),
        )
      }
      DeclData::Function(f) => self.function(f),
      _ => Err(error!(
        "unsupported declaration {:?}",
        a.node_kind(decl.node_id())
      )),
    }
  }
  fn params(&mut self, params: FormalParameters) -> Result<FormalParameters> {
    let a = self.src;
    if params.rest(a).is_some() {
      return Err(error!("rest parameter"));
    }
    let mut list = vec![];
    for p in a.nodes(params.items(a)) {
      let p = p
        .as_formal_parameter(a)
        .ok_or_else(|| error!("unsupported parameter"))?;
      let id = p
        .pattern(a)
        .as_binding_identifier(a)
        .ok_or_else(|| error!("destructured parameter"))?;
      let name = self.ident(id.node_id(), id.name(a));
      let pat = self
        .out
        .formal_parameter_pattern_binding_identifier(DUMMY, name);
      let init = p.initializer(a).map(|n| self.expr(n)).transpose()?;
      list.push(self.out.formal_parameter_item_formal_parameter(
        DUMMY,
        SubRange::empty(),
        pat,
        None,
        init,
        false,
      ));
    }
    let items = self.out.add_sub_range(list);
    Ok(
      self
        .out
        .formal_parameters(DUMMY, items, None, params.kind(a)),
    )
  }
  fn body(&mut self, b: FunctionBody) -> Result<FunctionBody> {
    self.check_directives(b.directives(self.src))?;
    let list = self.list(b.body(self.src))?;
    Ok(self.out.function_body(DUMMY, SubRange::empty(), list))
  }
  fn function(&mut self, f: Function) -> Result<Stmt> {
    let a = self.src;
    let id = f.id(a).ok_or_else(|| error!("missing function name"))?;
    let name = self.ident(id.node_id(), id.name(a));
    let id = self.out.binding_identifier(DUMMY, name);
    let p = self.params(f.params(a))?;
    let body = self.body(f.body(a))?;
    Ok(self.out.stmt_decl_function(
      DUMMY,
      FunctionType::FunctionDeclaration,
      Some(id),
      None,
      None,
      p,
      None,
      body,
      f.generator(a),
      f.r#async(a),
    ))
  }
  fn key(&mut self, key: PropertyKey) -> Result<PropertyKey> {
    let a = self.src;
    Ok(match a.property_key_data(key) {
      PropertyKeyData::IdentifierName(id) => {
        let name = self.out.add_utf8(a.get_utf8(id.name(a)));
        self.out.property_key_identifier_name(DUMMY, name)
      }
      PropertyKeyData::Expr(e) => PropertyKey::Expr(self.expr(e)?),
    })
  }
  fn target(&mut self, t: SimpleAssignmentTarget) -> Result<SimpleAssignmentTarget> {
    let a = self.src;
    Ok(match a.simple_assignment_target_data(t) {
      SimpleAssignmentTargetData::IdentifierReference(id) => {
        let name = self.ident(id.node_id(), id.name(a));
        self
          .out
          .simple_assignment_target_identifier_reference(DUMMY, name)
      }
      SimpleAssignmentTargetData::MemberExpression(m) => {
        let object = self.expr(m.object(a))?;
        let key = self.key(m.property(a))?;
        self.out.simple_assignment_target_member_expression(
          DUMMY,
          object,
          key,
          m.computed(a),
          m.optional(a),
        )
      }
      _ => return Err(error!("unsupported assignment target")),
    })
  }
  fn args(&mut self, args: SubRange<Argument>) -> Result<SubRange<Argument>> {
    let mut list = vec![];
    for arg in self.src.nodes(args) {
      let e = arg
        .as_expr(self.src)
        .ok_or_else(|| error!("spread arguments"))?;
      list.push(Argument::Expr(self.expr(e)?));
    }
    Ok(self.out.add_sub_range(list))
  }
  fn literal(&mut self, edit: Edit) -> Result<Expr> {
    use serde_json::Value;
    Ok(match edit {
      Edit::Literal(Value::Null) => self.out.expr_null_literal(DUMMY),
      Edit::Literal(Value::Bool(b)) => self.out.expr_boolean_literal(DUMMY, b),
      Edit::Literal(Value::Number(n)) => {
        let number = n
          .as_f64()
          .filter(|n| n.is_finite() && !n.is_sign_negative())
          .ok_or_else(|| error!("unsupported number"))?;
        self.out.expr_numeric_literal(DUMMY, number, None)
      }
      Edit::Literal(Value::String(s)) => {
        let value = self.out.add_wtf8(Wtf8::from_str(&s));
        let raw = self
          .out
          .add_utf8(&serde_json::to_string(&s).expect("serialize JS string"));
        self.out.expr_string_literal(DUMMY, value, raw)
      }
      Edit::Undefined => {
        let zero = self.out.expr_numeric_literal(DUMMY, 0., None);
        self
          .out
          .expr_unary_expression(DUMMY, zero, UnaryOperator::Void)
      }
      _ => return Err(error!("unsupported expression replacement")),
    })
  }
  fn expr(&mut self, expr: Expr) -> Result<Expr> {
    let a = self.src;
    if let Some(edit) = self.edits.remove(&expr.node_id().raw()) {
      return self.literal(edit);
    }
    Ok(match a.expr_data(expr) {
      ExprData::IdentifierReference(id) => {
        let name = self.ident(id.node_id(), id.name(a));
        self.out.expr_identifier_reference(DUMMY, name)
      }
      ExprData::NumericLiteral(n) => self.out.expr_numeric_literal(DUMMY, n.value(a), None),
      ExprData::StringLiteral(s) => {
        let value = self.out.add_wtf8(a.get_wtf8(s.value(a)));
        let raw = self.out.add_utf8(a.get_utf8(s.raw(a)));
        self.out.expr_string_literal(DUMMY, value, raw)
      }
      ExprData::BooleanLiteral(b) => self.out.expr_boolean_literal(DUMMY, b.value(a)),
      ExprData::NullLiteral(_) => self.out.expr_null_literal(DUMMY),
      ExprData::ThisExpression(_) => self.out.expr_this_expression(DUMMY),
      ExprData::BinaryExpression(b) => {
        let l = self.expr(b.left(a))?;
        let r = self.expr(b.right(a))?;
        self.out.expr_binary_expression(DUMMY, l, r, b.operator(a))
      }
      ExprData::LogicalExpression(b) => {
        let l = self.expr(b.left(a))?;
        let r = self.expr(b.right(a))?;
        self.out.expr_logical_expression(DUMMY, l, r, b.operator(a))
      }
      ExprData::UnaryExpression(u) => {
        let e = self.expr(u.argument(a))?;
        self.out.expr_unary_expression(DUMMY, e, u.operator(a))
      }
      ExprData::UpdateExpression(u) => {
        let t = self.target(u.argument(a))?;
        self
          .out
          .expr_update_expression(DUMMY, t, u.operator(a), u.prefix(a))
      }
      ExprData::AssignmentExpression(s) => {
        let t = self.target(
          s.left(a)
            .as_simple_assignment_target(a)
            .ok_or_else(|| error!("destructured assignment"))?,
        )?;
        let value = self.expr(s.right(a))?;
        self.out.expr_assignment_expression(
          DUMMY,
          AssignmentTarget::SimpleAssignmentTarget(t),
          value,
          s.operator(a),
        )
      }
      ExprData::ConditionalExpression(c) => {
        let test = self.expr(c.test(a))?;
        let yes = self.expr(c.consequent(a))?;
        let no = self.expr(c.alternate(a))?;
        self.out.expr_conditional_expression(DUMMY, test, yes, no)
      }
      ExprData::MemberExpression(m) => {
        let object = self.expr(m.object(a))?;
        let property = self.key(m.property(a))?;
        self
          .out
          .expr_member_expression(DUMMY, object, property, m.computed(a), m.optional(a))
      }
      ExprData::CallExpression(c) => {
        let callee = self.expr(c.callee(a))?;
        let args = self.args(c.arguments(a))?;
        self
          .out
          .expr_call_expression(DUMMY, callee, None, args, c.optional(a), c.pure(a))
      }
      ExprData::NewExpression(c) => {
        let callee = self.expr(c.callee(a))?;
        let args = self.args(c.arguments(a))?;
        self.out.expr_new_expression(DUMMY, callee, None, args)
      }
      ExprData::ArrowFunctionExpression(f) => {
        let params = self.params(f.params(a))?;
        let body = match a.arrow_function_body_data(f.body(a)) {
          ArrowFunctionBodyData::FunctionBody(b) => ArrowFunctionBody::FunctionBody(self.body(b)?),
          ArrowFunctionBodyData::Expr(e) => ArrowFunctionBody::Expr(self.expr(e)?),
        };
        self.out.expr_arrow_function_expression(
          DUMMY,
          f.expression(a),
          f.r#async(a),
          None,
          params,
          None,
          body,
        )
      }
      ExprData::ArrayExpression(array) => {
        let mut items = vec![];
        for arg in a.optional_nodes(array.elements(a)) {
          let e = match arg {
            Some(arg) => Some(Argument::Expr(
              self.expr(arg.as_expr(a).ok_or_else(|| error!("array spread"))?)?,
            )),
            None => None,
          };
          items.push(e);
        }
        let list = self.out.add_sub_range(items);
        self.out.expr_array_expression(DUMMY, list)
      }
      ExprData::ObjectExpression(object) => {
        let mut props = vec![];
        for item in a.nodes(object.properties(a)) {
          let p = item
            .as_object_property(a)
            .ok_or_else(|| error!("object spread"))?;
          if p.method(a) {
            return Err(error!("object method"));
          }
          let key = self.key(p.key(a))?;
          let val = self.expr(p.value(a))?;
          // Expanding shorthand must not turn __proto__ into a prototype setter.
          if p.shorthand(a)
            && p
              .key(a)
              .as_identifier_name(a)
              .is_some_and(|id| a.get_utf8(id.name(a)) == "__proto__")
          {
            return Err(error!("__proto__ shorthand"));
          }
          props.push(self.out.object_property_kind_object_property(
            DUMMY,
            key,
            val,
            p.kind(a),
            false,
            false,
            p.computed(a),
          ));
        }
        let list = self.out.add_sub_range(props);
        self.out.expr_object_expression(DUMMY, list)
      }
      _ => {
        return Err(error!(
          "unsupported expression {:?}",
          a.node_kind(expr.node_id())
        ));
      }
    })
  }
}
