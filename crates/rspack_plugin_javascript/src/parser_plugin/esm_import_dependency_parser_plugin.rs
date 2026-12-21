use std::sync::Arc;

use rspack_core::{
  BoxDependency, ConstDependency, Dependency, DependencyRange, DependencyType, ExportPresenceMode,
  ImportAttributes, ImportPhase, ResourceIdentifier,
};
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  AssignmentOperator, BinaryExpression, BinaryOperator, CallExpression, Expr, ExprData, GetSpan,
  ImportDeclaration, PropertyKeyData, ScopeId, Span, VariableDeclaration, VariableDeclarator,
  VariableKind,
};

use super::{
  InnerGraphParserPlugin, JavascriptParserPlugin,
  common_js_imports_parse_plugin::{is_create_require_import, tag_create_require},
  import_phase::get_import_phase,
  inline_const::MAX_EVALUATED_CONST_STRING_LEN,
  inner_graph::state::InnerGraphUsageOperation,
};
use crate::{
  Atom,
  dependency::{
    ComputedWrite, ESMImportSideEffectDependency, ESMImportSpecifierDependency, ImportAccess,
    LogicalAssignment, create_resource_identifier_for_esm_dependency,
  },
  utils::{
    eval::{BasicEvaluatedExpression, DependencyData},
    object_properties::get_import_attributes,
  },
  visitors::{
    AllowedMemberTypes, AtomMembers, ExportedVariableInfo, ExpressionExpressionInfo,
    HookMemberExpression, JavascriptParser, MemberExpressionInfo, PatternIdentifier, TagInfoData,
    get_non_optional_member_chain_from_expr, get_non_optional_member_chain_from_member,
    get_non_optional_part,
  },
};

pub struct ESMImportDependencyParserPlugin;

pub const ESM_SPECIFIER_TAG: &str = "_identifier__esm_specifier_tag__";

fn track_member_write(
  parser: &mut JavascriptParser,
  span: Span,
  dep: &mut ESMImportSpecifierDependency,
) {
  let Some((target, delete)) = parser.member_write_target else {
    return;
  };
  let ast = parser.ast.ast;
  if target.span(ast) == span {
    dep.access = ImportAccess::MemberWrite;
  } else if !delete
    && target.computed(ast)
    && target.object(ast).span(ast) == span
    && let PropertyKeyData::Expr(key) = ast.property_key_data(target.property(ast))
  {
    // The helper is shared across scopes. Avoid both local bindings and
    // references that would otherwise resolve to globals.
    let helper = parser.namespace_ref_helper.get_or_insert_with(|| {
      let semantic = parser.ast.semantic;
      let mut name = String::from("__rspack_namespace_ref__");
      while semantic
        .iter_symbols()
        .any(|s| ast.get_wtf8(s.symbol.name).as_str() == Some(name.as_str()))
        || semantic
          .iter_references()
          .any(|r| r.reference.symbol.is_none() && ast.get_utf8(r.reference.name) == name)
      {
        name.push('_');
      }
      Atom::from(name)
    });
    dep.access = ImportAccess::ComputedWrite(Box::new(ComputedWrite {
      helper: helper.clone(),
      member: target.span(ast).into(),
      key: key.span(ast).into(),
      name: match &dep.access {
        ImportAccess::Computed(name) => Some(name.clone()),
        _ => None,
      },
    }));
  }
}

// The dependency boxes these IDs. SmallVec::into_vec gives short inline
// paths spare capacity that would immediately be shrunk again.
fn into_import_ids(ids: AtomMembers) -> Vec<Atom> {
  if ids.spilled() {
    return ids.into_vec();
  }
  let mut result = Vec::with_capacity(ids.len());
  for id in ids {
    result.push(id);
  }
  result
}

fn is_esm_specifier_reference(
  parser: &mut JavascriptParser,
  for_name: &str,
  member_expr_info: Option<&ExpressionExpressionInfo>,
) -> bool {
  if for_name == ESM_SPECIFIER_TAG {
    return true;
  }

  let Some(member_expr_info) = member_expr_info else {
    return false;
  };
  let ExportedVariableInfo::VariableInfo(root_info_id) = &member_expr_info.root_info else {
    return false;
  };

  parser
    .get_variable_tag_data::<ESMSpecifierData>(*root_info_id, ESM_SPECIFIER_TAG)
    .is_some()
}

fn check_import_phase(parser: &mut JavascriptParser, phase: ImportPhase) {
  if !parser.compiler_options.experiments.defer_import && phase == ImportPhase::Defer {
    parser.add_error(rspack_error::error!("deferImport is still an experimental feature. To continue using it, please enable 'experiments.deferImport'.").into());
  }
  if !parser.compiler_options.experiments.source_import && phase == ImportPhase::Source {
    parser.add_error(rspack_error::error!("sourceImport is still an experimental feature. To continue using it, please enable 'experiments.sourceImport'.").into());
  }
}

#[derive(Debug, Clone)]
pub struct ESMSpecifierData {
  pub name: Atom,
  pub source: Atom,
  pub resource_identifier: ResourceIdentifier,
  pub ids: AtomMembers,
  pub namespace_import: bool,
  pub source_order: i32,
  pub phase: ImportPhase,
  pub attributes: Option<ImportAttributes>,
}

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ESMImportDependencyParserPlugin {
  fn import(
    &self,
    parser: &mut JavascriptParser<'p>,
    import_decl: ImportDeclaration,
    source: &Atom,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    parser.last_esm_import_order += 1;
    let attributes = get_import_attributes(ast, import_decl.attributes(ast));
    let phase = get_import_phase(parser, import_decl.phase(ast));
    check_import_phase(parser, phase);
    let import_span = import_decl.span(ast);
    let resource_identifier =
      create_resource_identifier_for_esm_dependency(source, phase, attributes.as_ref());
    let dependency = ESMImportSideEffectDependency::new(
      source.clone(),
      parser.last_esm_import_order,
      import_span.into(),
      DependencyType::EsmImport,
      phase,
      attributes,
      resource_identifier,
      parser.to_dependency_location(DependencyRange::from(import_span)),
      false,
    );
    parser.last_import_resource_identifier = Some((import_decl.node_id(), resource_identifier));

    parser.add_dependency(BoxDependency::new(dependency));

    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      import_span.into(),
      if parser.is_asi_position(import_span.real_lo()) {
        ";".into()
      } else {
        "".into()
      },
    )));
    parser.unset_asi_position(import_span.real_hi());
    Some(true)
  }

  fn import_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ImportDeclaration,
    source: &Atom,
    id: Option<&Atom>,
    name: &Atom,
    identifier: swc_next_ecma_ast::BindingIdentifier,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let is_create_require = is_create_require_import(parser, source, id);
    let phase = get_import_phase(parser, statement.phase(ast));
    if id.is_none() && phase == ImportPhase::Evaluation {
      parser.namespace_keys.get_or_insert_default();
    }
    let attributes = get_import_attributes(ast, statement.attributes(ast));
    let resource_identifier = match parser.last_import_resource_identifier {
      Some((node, resource_identifier)) if node == statement.node_id() => resource_identifier,
      _ => create_resource_identifier_for_esm_dependency(source, phase, attributes.as_ref()),
    };
    let resolution = parser
      .definitions_db
      .resolve_binding(parser.ast, identifier);
    parser.tag_variable_resolved(
      name.clone(),
      ESM_SPECIFIER_TAG,
      Some(TagInfoData::into_any(ESMSpecifierData {
        name: name.clone(),
        source: source.clone(),
        resource_identifier,
        ids: id.into_iter().cloned().collect(),
        namespace_import: id.is_none(),
        source_order: parser.last_esm_import_order,
        phase,
        attributes,
      })),
      crate::visitors::VariableInfoFlags::TAGGED,
      resolution,
    );
    if is_create_require {
      tag_create_require(parser, name.clone());
    }
    Some(true)
  }

  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    let keys = parser.namespace_keys.as_mut()?;
    let ast = parser.ast.ast;
    // Symbol IDs are local to the original AST. Never evaluate an initializer
    // just to infer a property name.
    if parser.active_synthetic_ast.is_none() && declaration.kind(ast) == VariableKind::Const {
      let literal = declarator.init(ast)?.as_string_literal(ast)?;
      let name = ast.get_wtf8(literal.value(ast)).as_str()?;
      // Each access serializes the key in its own dependency.
      if name.len() > MAX_EVALUATED_CONST_STRING_LEN {
        return None;
      }
      let binding = declarator.id(ast).as_binding_identifier(ast)?;
      let symbol = parser.ast.semantic.symbol_of(binding.node_id())?;
      keys.insert(symbol, name);
    }
    None
  }

  fn binary_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: BinaryExpression,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if expr.operator(ast) != BinaryOperator::In {
      return None;
    }
    let right = parser.evaluate_expression(expr.right(ast));
    if !right.is_identifier() {
      return None;
    }
    let root_info = right.root_info();
    let ESMSpecifierData {
      source,
      name,
      resource_identifier,
      mut ids,
      namespace_import,
      source_order,
      phase,
      attributes,
    } = if let ExportedVariableInfo::VariableInfo(variable) = root_info {
      parser
        .get_variable_tag_data::<ESMSpecifierData>(*variable, ESM_SPECIFIER_TAG)?
        .clone()
    } else {
      return None;
    };
    let left = parser.evaluate_expression(expr.left(ast));
    if left.could_have_side_effects() {
      return None;
    }
    let left = left.as_string()?;
    let members = right.members().map_or_default(|v| v.as_slice());
    let direct_import = members.is_empty();
    ids.extend(members.iter().cloned());
    ids.push(left.into());

    let expr_span = expr.span(ast);
    let range = DependencyRange::from(expr_span);
    let loc = parser.to_dependency_location(range);
    let mut dep = ESMImportSpecifierDependency::new(
      source,
      name,
      source_order,
      parser.in_short_hand,
      !parser.is_asi_position(expr_span.real_lo()),
      !parser.needs_space_before(range.start),
      range,
      into_import_ids(ids),
      parser.in_tagged_template_tag,
      direct_import,
      namespace_import,
      ExportPresenceMode::None,
      None,
      phase,
      attributes,
      resource_identifier,
      loc,
    );
    dep.evaluated_in_operator = true;

    let dep_id = *dep.id();
    let dep_idx = parser.next_dependency_idx();
    parser.add_dependency(BoxDependency::new(dep));

    if let Some(in_guard) = parser.dependencies_in_branch_guard.as_mut() {
      in_guard.insert(range, dep_id);
    }

    InnerGraphParserPlugin::on_usage(
      parser,
      InnerGraphUsageOperation::ESMImportSpecifier(dep_idx),
    );

    Some(true)
  }

  fn evaluate_binary_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: BinaryExpression,
    left: &BasicEvaluatedExpression<'p>,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    let ast = parser.ast.ast;
    if expr.operator(ast) != BinaryOperator::In {
      return None;
    }
    let dep_id = parser
      .dependencies_in_branch_guard
      .as_ref()?
      .get(&DependencyRange::from(expr.span(ast)))
      .copied()?;
    let right = parser.evaluate_expression(expr.right(ast));
    if !right.is_identifier() {
      return None;
    }
    let ExportedVariableInfo::VariableInfo(root) = right.root_info() else {
      return None;
    };
    parser.get_variable_tag_data::<ESMSpecifierData>(*root, ESM_SPECIFIER_TAG)?;
    let span = expr.span(ast);
    let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
    res.set_dependency(DependencyData::Dependency(dep_id));
    res.set_side_effects(left.could_have_side_effects());
    Some(res)
  }

  fn can_collect_destructuring_assignment_properties(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: Expr,
  ) -> Option<bool> {
    if let MemberExpressionInfo::Expression(info) =
      parser.get_member_expression_info_from_expr(expr, AllowedMemberTypes::Expression)?
      && let ExportedVariableInfo::VariableInfo(id) = &info.root_info
      && parser
        .get_variable_tag_data::<ESMSpecifierData>(*id, ESM_SPECIFIER_TAG)
        .is_some()
    {
      return Some(true);
    }
    None
  }

  fn pattern(
    &self,
    parser: &mut JavascriptParser<'p>,
    ident: PatternIdentifier,
    for_name: &str,
  ) -> Option<bool> {
    if parser.in_assignment_pattern && for_name == ESM_SPECIFIER_TAG {
      return self.identifier(parser, ident.span(parser.ast.ast), for_name);
    }
    None
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    span: Span,
    for_name: &str,
  ) -> Option<bool> {
    if for_name != ESM_SPECIFIER_TAG {
      return None;
    }
    let mut range = DependencyRange::from(span);
    let mut access = ImportAccess::Read;
    if parser.in_assignment_pattern {
      let ast = parser.ast.ast;
      let assign = parser.assignment;
      let op = assign.and_then(|expr| match expr.operator(ast) {
        AssignmentOperator::LogicalAndAssign => Some(LogicalAssignment::And),
        AssignmentOperator::LogicalOrAssign => Some(LogicalAssignment::Or),
        AssignmentOperator::NullishAssign => Some(LogicalAssignment::Nullish),
        _ => None,
      });
      let inferred_class = assign
        .filter(|expr| op.is_some() || expr.operator(ast) == AssignmentOperator::Assign)
        .map(|expr| (expr.span(ast), expr.right(ast)))
        .or_else(|| {
          parser
            .assignment_default
            .map(|p| (p.span(ast), p.right(ast)))
        })
        .filter(|(target, _)| target.start == span.start)
        .and_then(|(_, rhs)| rhs.as_class(ast))
        .filter(|class| class.id(ast).is_none())
        .map(|class| class.span(ast).into());
      access = if let (Some(expr), Some(op)) = (assign, op) {
        let assignment = expr.span(ast);
        let rhs = expr.right(ast).span(ast);
        range = Span::new(assignment.start, rhs.start).into();
        ImportAccess::Assignment {
          op,
          tail: Span::new(rhs.end, assignment.end).into(),
          infer_name: inferred_class.is_some(),
        }
      } else {
        ImportAccess::BindingWrite {
          inferred_class,
          write_only: assign.is_some_and(|expr| expr.operator(ast) == AssignmentOperator::Assign),
        }
      };
    }
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let settings = ESMSpecifierData::downcast_ref(tag_info.data.as_deref()?).clone();
    let referenced_properties_in_destructuring = parser
      .destructuring_assignment_properties
      .get(&span)
      .cloned();
    let loc = parser.to_dependency_location(range);
    let mut dep = ESMImportSpecifierDependency::new(
      settings.source,
      settings.name,
      settings.source_order,
      parser.in_short_hand,
      !parser.is_asi_position(range.start),
      !parser.needs_space_before(range.start),
      range,
      into_import_ids(settings.ids),
      parser.in_tagged_template_tag,
      true,
      settings.namespace_import && referenced_properties_in_destructuring.is_some(),
      ESMImportSpecifierDependency::create_export_presence_mode(parser.javascript_options),
      referenced_properties_in_destructuring,
      settings.phase,
      settings.attributes,
      settings.resource_identifier,
      loc,
    );
    dep.access = access;
    if settings.namespace_import
      && settings.phase == ImportPhase::Evaluation
      && parser.active_synthetic_ast.is_none()
      && !parser.in_tagged_template_tag
      && let Some((key, is_call)) = parser.computed_member
      && !(is_call && parser.javascript_options.strict_this_context_on_imports == Some(true))
      && let Some(keys) = &parser.namespace_keys
      && let Some(reference) = parser.ast.semantic.reference_of(key.node_id())
      && let Some(symbol) = parser.ast.semantic.reference(reference).symbol
      && let Some(&name) = keys.get(&symbol)
    {
      dep.access = ImportAccess::Computed(Atom::from(name));
      dep.namespace_object_as_context = is_call;
    }
    track_member_write(parser, span, &mut dep);
    let dep_id = *dep.id();
    let dep_idx = parser.next_dependency_idx();
    parser.add_dependency(BoxDependency::new(dep));

    if let Some(in_guard) = parser.dependencies_in_branch_guard.as_mut() {
      in_guard.insert(range, dep_id);
    }

    InnerGraphParserPlugin::on_usage(
      parser,
      InnerGraphUsageOperation::ESMImportSpecifier(dep_idx),
    );

    Some(true)
  }

  fn call_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    for_name: &str,
    members: &[Atom],
    members_optionals: &[bool],
    _member_ranges: &[Span],
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let callee = call_expr.callee(ast);
    if for_name != ESM_SPECIFIER_TAG {
      return None;
    }
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let settings = ESMSpecifierData::downcast_ref(tag_info.data.as_deref()?).clone();

    let non_optional_members = get_non_optional_part(members, members_optionals);
    let span = if members.len() > non_optional_members.len() {
      let expr = get_non_optional_member_chain_from_expr(
        ast,
        callee,
        (members.len() - non_optional_members.len()) as i32,
      );
      expr.span(ast)
    } else {
      callee.span(ast)
    };
    let mut ids = settings.ids;
    ids.extend(non_optional_members.iter().cloned());
    let direct_import = members.is_empty();
    let range = DependencyRange::from(span);
    let ns_access = settings.namespace_import && !ids.is_empty();
    let mut dep = ESMImportSpecifierDependency::new(
      settings.source,
      settings.name,
      settings.source_order,
      false,
      !parser.is_asi_position(call_expr.span(ast).real_lo()),
      !parser.needs_space_before(range.start),
      range,
      into_import_ids(ids),
      true,
      direct_import,
      ns_access,
      ESMImportSpecifierDependency::create_export_presence_mode(parser.javascript_options),
      // we don't need to pass destructuring properties here, since this is a call expr,
      // pass destructuring properties here won't help for tree shaking.
      None,
      settings.phase,
      settings.attributes,
      settings.resource_identifier,
      parser.to_dependency_location(range),
    );
    dep.namespace_object_as_context = parser
      .javascript_options
      .strict_this_context_on_imports
      .unwrap_or(false)
      && !direct_import
      && members.len() == non_optional_members.len();
    let dep_id = *dep.id();
    let dep_idx = parser.next_dependency_idx();
    parser.add_dependency(BoxDependency::new(dep));

    if let Some(in_guard) = parser.dependencies_in_branch_guard.as_mut() {
      in_guard.insert(range, dep_id);
    }

    InnerGraphParserPlugin::on_usage(
      parser,
      InnerGraphUsageOperation::ESMImportSpecifier(dep_idx),
    );

    parser.walk_arguments(ast.nodes(call_expr.arguments(ast)));
    Some(true)
  }

  fn member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    member_expr: HookMemberExpression,
    for_name: &str,
    members: &[Atom],
    members_optionals: &[bool],
    _member_ranges: &[Span],
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if for_name != ESM_SPECIFIER_TAG {
      return None;
    }
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let settings = ESMSpecifierData::downcast_ref(tag_info.data.as_deref()?).clone();

    let non_optional_members = get_non_optional_part(members, members_optionals);
    let span = if members.len() > non_optional_members.len() {
      let expr = get_non_optional_member_chain_from_member(
        ast,
        member_expr.ecma()?,
        (members.len() - non_optional_members.len()) as i32,
      );
      expr.span(ast)
    } else {
      member_expr.span(ast)
    };
    let mut ids = settings.ids;
    ids.extend(non_optional_members.iter().cloned());
    let range = DependencyRange::from(span);
    let ns_access = settings.namespace_import && !ids.is_empty();
    let referenced_properties_in_destructuring = parser
      .destructuring_assignment_properties
      .get(&member_expr.span(ast))
      .cloned();
    let mut dep = ESMImportSpecifierDependency::new(
      settings.source,
      settings.name,
      settings.source_order,
      false,
      !parser.is_asi_position(member_expr.span(ast).real_lo()),
      !parser.needs_space_before(range.start),
      range,
      into_import_ids(ids),
      false,
      false, // x.xx()
      ns_access,
      ESMImportSpecifierDependency::create_export_presence_mode(parser.javascript_options),
      referenced_properties_in_destructuring,
      settings.phase,
      settings.attributes,
      settings.resource_identifier,
      parser.to_dependency_location(range),
    );
    if !members.is_empty() && members.len() == non_optional_members.len() {
      track_member_write(parser, span, &mut dep);
    }
    let dep_id = *dep.id();
    let dep_idx = parser.next_dependency_idx();
    parser.add_dependency(BoxDependency::new(dep));

    if let Some(in_guard) = parser.dependencies_in_branch_guard.as_mut() {
      in_guard.insert(range, dep_id);
    }

    InnerGraphParserPlugin::on_usage(
      parser,
      InnerGraphUsageOperation::ESMImportSpecifier(dep_idx),
    );

    Some(true)
  }

  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    member_expr_info: Option<&ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if is_esm_specifier_reference(parser, for_name, member_expr_info)
      && let Some(deps_in_guard) = &parser.dependencies_in_branch_guard
      && let Some(dep) = deps_in_guard.get(&DependencyRange::new(start, end))
    {
      let mut res = BasicEvaluatedExpression::with_range(start, end);
      res.set_dependency(DependencyData::Dependency(*dep));
      return Some(res);
    }
    None
  }

  fn is_pure(&self, parser: &mut JavascriptParser<'p>, expr: Expr) -> Option<bool> {
    let ast = parser.ast.ast;
    let member = expr.as_member_expression(ast)?;
    if member.optional(ast) {
      return None;
    }
    let is_pure_static_key = if member.computed(ast) {
      let PropertyKeyData::Expr(key_expr) = ast.property_key_data(member.property(ast)) else {
        return None;
      };
      match ast.expr_data(key_expr) {
        ExprData::StringLiteral(_)
        | ExprData::NumericLiteral(_)
        | ExprData::BooleanLiteral(_)
        | ExprData::BigIntLiteral(_)
        | ExprData::NullLiteral(_) => true,
        ExprData::TemplateLiteral(template) => {
          template.expressions(ast).is_empty() && template.quasis(ast).len() == 1
        }
        _ => false,
      }
    } else {
      member.property(ast).as_identifier_name(ast).is_some()
    };
    if !is_pure_static_key {
      return None;
    }

    let ident = member.object(ast).as_identifier_reference(ast)?;
    if parser.active_synthetic_ast.is_none() {
      let symbol = parser
        .ast
        .semantic
        .reference_of(ident.node_id())
        .and_then(|reference| parser.ast.semantic.reference(reference).symbol)?;
      if parser.ast.semantic.scope_of_symbol(symbol) != ScopeId::MODULE {
        return None;
      }
    } else if parser
      .ast
      .semantic
      .reference_of(ident.node_id())
      .is_some_and(|reference| parser.ast.semantic.reference(reference).symbol.is_some())
    {
      return None;
    }

    let binding_state = parser
      .get_variable_info(ast.get_utf8(ident.name(ast)))?
      .binding_state();
    let settings =
      parser.get_variable_tag_data::<ESMSpecifierData>(binding_state, ESM_SPECIFIER_TAG)?;
    // Accessing a deferred namespace (`import defer * as ns`) triggers evaluation of the target module.
    if settings.namespace_import && settings.ids.is_empty() && !settings.phase.is_defer() {
      return Some(true);
    }
    None
  }
}
