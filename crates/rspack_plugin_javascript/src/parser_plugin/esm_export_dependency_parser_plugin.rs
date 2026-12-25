use std::sync::Arc;

use itertools::Itertools;
use rspack_core::{
  BoxDependency, ConstDependency, DependencyRange, DependencyType, EvaluatedInlinableValue,
  ImportPhase,
};
use rspack_util::{SpanExt, concat_string, ryu_js, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  CommentKind, DeclData, ExportDefaultDeclarationKind, ExportDefaultDeclarationKindData, ExprData,
  GetSpan, Span, StmtData, VariableKind,
};

use super::{
  DEFAULT_STAR_JS_WORD, JS_DEFAULT_KEYWORD, JavascriptParserPlugin,
  esm_import_dependency_parser_plugin::{ESM_SPECIFIER_TAG, ESMSpecifierData},
  inline_const::{
    ConstValueData, EvaluatedConstValue, INLINABLE_CONST_TAG, to_evaluated_const_value,
  },
  inner_graph::state::InnerGraphMapUsage,
  this_free::{default_export_this_free, finish_this_free_exports, local_export_this_free},
};
use crate::{
  Atom, InnerGraphParserPlugin,
  dependency::{
    DeclarationId, DeclarationInfo, ESMExportExpressionDependency, ESMExportHeaderDependency,
    ESMExportImportedSpecifierDependency, ESMExportSpecifierDependency,
    ESMImportSideEffectDependency, create_resource_identifier_for_esm_dependency,
  },
  parser_plugin::compatibility_plugin::CompatibilityPlugin,
  utils::object_properties::get_import_attributes,
  visitors::{
    BindingState, ExportDefaultDeclaration, ExportImport, ExportLocal, JavascriptParser,
    create_traceable_error,
  },
};

pub struct ESMExportDependencyParserPlugin;

fn to_inlinable_export(value: &EvaluatedConstValue) -> Option<EvaluatedInlinableValue> {
  match value {
    EvaluatedConstValue::Null => Some(EvaluatedInlinableValue::new_null()),
    EvaluatedConstValue::Undefined => Some(EvaluatedInlinableValue::new_undefined()),
    EvaluatedConstValue::Boolean(v) => Some(EvaluatedInlinableValue::new_boolean(*v)),
    EvaluatedConstValue::Number(number) => {
      (ryu_js::format_number_literal(&mut ryu_js::Buffer::new(), *number).len()
        <= EvaluatedInlinableValue::SHORT_SIZE)
        .then(|| EvaluatedInlinableValue::new_number(*number))
    }
    EvaluatedConstValue::String(string) => (string.len() <= EvaluatedInlinableValue::SHORT_SIZE)
      .then(|| EvaluatedInlinableValue::new_string(Atom::from(string.as_ref()))),
  }
}

/// Whether `name` is a top-level `const` with a value that can't be called, such
/// as a literal, an array or an object.
fn is_non_callable_const(parser: &mut JavascriptParser, name: &Atom) -> bool {
  let ast = parser.ast.ast;
  let init = ast
    .nodes(parser.ast.program.body(ast))
    .filter_map(|statement| match ast.stmt_data(statement) {
      StmtData::Declaration(declaration) => Some(declaration),
      StmtData::ExportNamedDeclaration(export) => export.declaration(ast),
      _ => None,
    })
    .filter_map(|declaration| match ast.decl_data(declaration) {
      DeclData::VariableDeclaration(variable) if variable.kind(ast) == VariableKind::Const => {
        Some(variable)
      }
      _ => None,
    })
    .flat_map(|variable| ast.nodes(variable.declarators(ast)))
    .find(|declarator| {
      declarator
        .id(ast)
        .as_binding_identifier(ast)
        .is_some_and(|id| name == ast.get_utf8(id.name(ast)))
    })
    .and_then(|declarator| declarator.init(ast));
  init.is_some_and(|init| {
    init.as_object_expression(ast).is_some()
      || parser
        .evaluate_expression(init)
        .is_primitive_type()
        .is_some()
  })
}

fn create_default_exported_namespace_dependency(
  parser: &mut JavascriptParser,
  statement: ExportDefaultDeclaration,
  state: Option<BindingState>,
) -> Option<ESMExportImportedSpecifierDependency> {
  let ast = parser.ast.ast;
  let settings = parser
    .get_variable_tag_data::<ESMSpecifierData>(state?, ESM_SPECIFIER_TAG)
    .filter(|settings| settings.namespace_import && settings.ids.is_empty())?
    .clone();
  let statement_span = statement.span(ast);
  let dep = ESMExportImportedSpecifierDependency::new(
    settings.source,
    settings.source_order,
    vec![],
    Some(JS_DEFAULT_KEYWORD.clone()),
    None,
    statement_span.into(),
    ESMExportImportedSpecifierDependency::create_export_presence_mode(parser.javascript_options),
    settings.phase,
    settings.attributes,
    settings.resource_identifier,
    parser.to_dependency_location(DependencyRange::from(statement_span)),
  );
  Some(dep)
}

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ESMExportDependencyParserPlugin {
  fn export(&self, parser: &mut JavascriptParser<'p>, statement: ExportLocal) -> Option<bool> {
    let ast = parser.ast.ast;
    let statement_span = statement.span(ast);
    let range = DependencyRange::from(statement_span);
    let loc = parser.to_dependency_location(range);
    let dep = ESMExportHeaderDependency::new(
      statement_span.into(),
      statement.declaration_span(ast).map(|span| span.into()),
      loc,
    );
    parser.add_presentational_dependency(Arc::new(dep));
    Some(true)
  }

  fn export_import(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportImport,
    source: &Atom,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let statement_span = statement.span(ast);
    parser.last_esm_import_order += 1;
    let clean_dep = ConstDependency::new(statement_span.into(), "".into());
    parser.add_presentational_dependency(Arc::new(clean_dep));
    let range = DependencyRange::from(statement_span);
    let loc = parser.to_dependency_location(range);
    let attributes = get_import_attributes(ast, statement.attributes(ast));
    let resource_identifier = create_resource_identifier_for_esm_dependency(
      source,
      ImportPhase::Evaluation,
      attributes.as_ref(),
    );
    let side_effect_dep = ESMImportSideEffectDependency::new(
      source.clone(),
      parser.last_esm_import_order,
      statement_span.into(),
      DependencyType::EsmExportImport,
      ImportPhase::Evaluation,
      attributes,
      resource_identifier,
      loc,
      statement.is_star_export(ast),
    );
    parser.add_dependency(BoxDependency::new(side_effect_dep));
    Some(true)
  }

  fn export_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportLocal,
    local_id: &Atom,
    export_name: &Atom,
    export_name_span: Span,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let statement_span = statement.span(ast);
    if let Some(binding) = parser.definitions_db.resolve_with_symbol(local_id).1 {
      parser
        .dynamic_import_references
        .record_exported_binding(binding);
    }
    if parser.javascript_options.is_create_require_enabled() {
      parser
        .created_require_references
        .record_exported_local(local_id.clone());
    }
    InnerGraphParserPlugin::add_variable_usage(
      parser,
      local_id,
      InnerGraphMapUsage::Value(export_name.clone()),
    );
    if !parser
      .build_info
      .esm_named_exports
      .insert(export_name.clone())
    {
      parser.add_error(
        create_traceable_error(
          "JavaScript parse error".into(),
          format!("Duplicate export of '{export_name}'"),
          parser.source.to_string(),
          export_name_span.into(),
        )
        .into(),
      );
    }
    let dep = if let Some((source, source_order, ids, phase, attributes, resource_identifier)) =
      parser
        .get_tag_data::<ESMSpecifierData>(local_id, ESM_SPECIFIER_TAG)
        .map(|settings| {
          (
            settings.source.clone(),
            settings.source_order,
            settings.ids.clone(),
            settings.phase,
            settings.attributes.clone(),
            settings.resource_identifier,
          )
        }) {
      let range = DependencyRange::from(statement_span);
      let loc = parser.to_dependency_location(range);
      let dep = ESMExportImportedSpecifierDependency::new(
        source,
        source_order,
        ids.into_vec(),
        Some(export_name.clone()),
        None,
        statement_span.into(),
        ESMExportImportedSpecifierDependency::create_export_presence_mode(
          parser.javascript_options,
        ),
        phase,
        attributes,
        resource_identifier,
        loc,
      );
      BoxDependency::new(dep)
    } else {
      let inlinable = parser
        .compiler_options
        .optimization
        .inline_exports
        .then(|| parser.get_tag_data::<ConstValueData>(local_id, INLINABLE_CONST_TAG))
        .flatten()
        .and_then(|data| to_inlinable_export(&data.value));
      let enum_value = parser
        .build_info
        .collected_typescript_info
        .as_ref()
        .and_then(|info| info.exported_enums.get(local_id).cloned());
      let variable = CompatibilityPlugin::update_nested_binding_declaration(parser, local_id);
      let this_free = local_export_this_free(parser, local_id);
      // Only an export named `then` is called implicitly.
      let non_callable = export_name == "then" && is_non_callable_const(parser, local_id);

      let range = DependencyRange::from(statement_span);
      let loc = parser.to_dependency_location(range);
      BoxDependency::new(ESMExportSpecifierDependency::new(
        export_name.clone(),
        if let Some(variable) = variable {
          variable
        } else {
          local_id.clone()
        },
        inlinable,
        enum_value,
        this_free,
        non_callable,
        statement_span.into(),
        loc,
      ))
    };
    let is_asi_safe = !parser.is_asi_position(statement_span.start);
    if !is_asi_safe {
      parser.set_asi_position(statement_span.end);
    }
    parser.add_dependency(dep);
    Some(true)
  }

  fn export_import_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportImport,
    source: &Atom,
    local_id: Option<&Atom>,
    export_name: Option<&Atom>,
    export_name_span: Option<Span>,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let statement_span = statement.span(ast);
    let star_export_index = if let Some(export_name) = export_name {
      if !parser
        .build_info
        .esm_named_exports
        .insert(export_name.clone())
      {
        parser.add_error(
          create_traceable_error(
            "JavaScript parse error".into(),
            format!("Duplicate export of '{export_name}'"),
            parser.source.to_string(),
            export_name_span.expect("should exist").into(),
          )
          .into(),
        );
      }
      None
    } else {
      Some(parser.build_info.all_star_exports.len())
    };
    let attributes = get_import_attributes(ast, statement.attributes(ast));
    let resource_identifier = create_resource_identifier_for_esm_dependency(
      source,
      ImportPhase::Evaluation,
      attributes.as_ref(),
    );
    let dep = ESMExportImportedSpecifierDependency::new(
      source.clone(),
      parser.last_esm_import_order,
      local_id.map_or_default(|id| vec![id.clone()]),
      export_name.cloned(),
      star_export_index,
      statement_span.into(),
      ESMExportImportedSpecifierDependency::create_export_presence_mode(parser.javascript_options),
      ImportPhase::Evaluation,
      attributes,
      resource_identifier,
      parser.to_dependency_location(DependencyRange::from(statement_span)),
    );
    if export_name.is_none() {
      parser.build_info.all_star_exports.push(dep.id);
    }
    let is_asi_safe = !parser.is_asi_position(statement_span.start);
    if !is_asi_safe {
      parser.set_asi_position(statement_span.end);
    }
    parser.add_dependency(BoxDependency::new(dep));
    Some(true)
  }

  fn export_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    statement: ExportDefaultDeclaration,
    expr: ExportDefaultDeclarationKind,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let expr_data = ast.export_default_declaration_kind_data(expr);
    let expr_span = expr.span(ast);
    let statement_span = statement.span(ast);
    // Both tag checks refer to the same binding; no hook mutates it between them.
    let identifier_state = if let ExportDefaultDeclarationKindData::Expr(expression) = expr_data
      && let ExprData::IdentifierReference(identifier) = ast.expr_data(expression)
    {
      let resolution = parser
        .definitions_db
        .semantic_context
        .identifier_resolution(parser.ast, identifier);
      parser
        .definitions_db
        .resolve_identifier(parser.ast, identifier, resolution)
    } else {
      None
    };
    if let Some(dep) =
      create_default_exported_namespace_dependency(parser, statement, identifier_state)
    {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        DependencyRange::new(statement_span.real_lo(), expr_span.real_lo()),
        "".into(),
      )));
      parser.add_dependency(BoxDependency::new(dep));
      return Some(true);
    }

    let comment = parser
      .ast
      .comments
      .leading
      .get(&expr_span.start)
      .map_or_default(|c| {
        c.iter()
          .dedup()
          .map(|c| match c.kind {
            CommentKind::Block => concat_string!("/*", c.text, "*/"),
            CommentKind::Line => format!("//{}\n", c.text),
          })
          .collect_vec()
          .join("")
      });
    let declaration = match expr_data {
      ExportDefaultDeclarationKindData::Function(f) => {
        let start = f.span(ast).real_lo();
        let params = f.params(ast);
        let end = if let Some(first_arg) = ast.first(params.items(ast)) {
          first_arg.span(ast).real_lo()
        } else if let Some(rest) = params.rest(ast) {
          rest.span(ast).real_lo()
        } else {
          f.body(ast).span(ast).real_lo()
        };
        Some(DeclarationId::Func(DeclarationInfo::new(
          DependencyRange::new(start, end),
          concat_string!(
            if f.r#async(ast) { "async " } else { "" },
            "function",
            if f.generator(ast) { "*" } else { "" },
            " "
          ),
          concat_string!(
            "(",
            if params.items(ast).is_empty() && params.rest(ast).is_none() {
              ") "
            } else {
              ""
            }
          ),
        )))
      }
      ExportDefaultDeclarationKindData::Class(c) => c
        .id(ast)
        .map(|identifier| DeclarationId::Id(ast.get_utf8(identifier.name(ast)).to_string())),
      _ => None,
    };
    let inline_exports = parser.compiler_options.optimization.inline_exports;
    let inlinable = match expr_data {
      ExportDefaultDeclarationKindData::Expr(expression) if inline_exports => {
        if let ExprData::IdentifierReference(_) = ast.expr_data(expression) {
          identifier_state
            .and_then(|state| {
              parser.get_variable_tag_data::<ConstValueData>(state, INLINABLE_CONST_TAG)
            })
            .and_then(|data| to_inlinable_export(&data.value))
        } else {
          to_evaluated_const_value(&parser.evaluate_expression(expression))
            .as_ref()
            .and_then(to_inlinable_export)
        }
      }
      _ => None,
    };
    let this_free = default_export_this_free(parser, expr_data);
    let dep = ESMExportExpressionDependency::new(
      expr_span.into(),
      statement_span.into(),
      comment,
      declaration,
      inlinable,
      this_free,
      parser.to_dependency_location(DependencyRange::from(expr_span)),
    );
    parser.add_dependency(BoxDependency::new(dep));
    let name = match expr_data {
      ExportDefaultDeclarationKindData::Function(function) => function.id(ast),
      ExportDefaultDeclarationKindData::Class(class) => class.id(ast),
      _ => None,
    }
    .map_or_else(
      || DEFAULT_STAR_JS_WORD.clone(),
      |identifier| Atom::from(ast.get_utf8(identifier.name(ast))),
    );
    InnerGraphParserPlugin::add_variable_usage(
      parser,
      &name,
      InnerGraphMapUsage::Value(JS_DEFAULT_KEYWORD.clone()),
    );
    Some(true)
  }

  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    finish_this_free_exports(parser);
    None
  }
}
