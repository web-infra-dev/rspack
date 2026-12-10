use std::sync::Arc;

use itertools::Itertools;
use rspack_core::{BoxDependency, ConstDependency, DependencyRange, DependencyType, ImportPhase};
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  CommentKind, ExportDefaultDeclarationKind, ExportDefaultDeclarationKindData, GetSpan,
  IdentifierReference, Span, SymbolId,
};
use swc_next_ecma_semantic::SymbolFlags;

use super::{
  DEFAULT_STAR_JS_WORD, JS_DEFAULT_KEYWORD, JavascriptParserPlugin,
  esm_import_dependency_parser_plugin::{ESM_SPECIFIER_TAG, ESMSpecifierData},
  inline_const::{ConstValueData, INLINABLE_CONST_TAG, to_evaluated_inlinable_value},
  inner_graph::state::InnerGraphMapUsage,
  this_free::{default_export_this_free, finish_this_free_exports, local_export_this_free},
};
use crate::{
  Atom, ConstValue, InnerGraphParserPlugin,
  dependency::{
    DeclarationId, DeclarationInfo, ESMExportExpressionDependency, ESMExportHeaderDependency,
    ESMExportImportedSpecifierDependency, ESMExportSpecifierDependency,
    ESMImportSideEffectDependency, create_resource_identifier_for_esm_dependency,
  },
  parser_plugin::compatibility_plugin::{
    CompatibilityPlugin, NESTED_IDENTIFIER_TAG, NestedRequireData,
  },
  utils::object_properties::get_import_attributes,
  visitors::{
    BindingState, ExportDefaultDeclaration, ExportImport, ExportLocal, JavascriptParser,
    create_traceable_error,
  },
};

pub struct ESMExportDependencyParserPlugin;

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

fn reusable_default_export_local(
  parser: &JavascriptParser<'_>,
  identifier: IdentifierReference,
  symbol: SymbolId,
  state: BindingState,
  export_span: Span,
) -> Option<DeclarationId> {
  if parser
    .get_variable_tag_data::<NestedRequireData>(state, NESTED_IDENTIFIER_TAG)
    .is_some()
  {
    return None;
  }

  let ast = parser.ast.ast;
  let semantic = parser.ast.semantic;
  let mut declarations = semantic.declarations(symbol);
  let declaration = declarations.next()?;
  if declarations.len() != 0
    || Some(declaration.scope) != semantic.scope_of(parser.ast.program.node_id())
    || ast.span(declaration.node).end > export_span.start
    || declaration.flags.contains(SymbolFlags::AMBIENT)
  {
    return None;
  }

  let stable = declaration.flags.contains(SymbolFlags::CONST_VAR)
    || (declaration
      .flags
      .intersects(SymbolFlags::VARIABLE | SymbolFlags::FUNCTION)
      && !semantic
        .uses(symbol)
        .iter()
        .any(|&reference| semantic.reference(reference).flags.is_write()));
  stable.then(|| DeclarationId::Local(Atom::from(ast.get_utf8(identifier.name(ast)))))
}

#[rspack_macros::implemented_javascript_parser_hooks]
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
      let const_value = parser
        .get_tag_data::<ConstValueData>(local_id, INLINABLE_CONST_TAG)
        .map(|data| data.value.clone());
      let enum_value = parser
        .build_info
        .collected_typescript_info
        .as_ref()
        .and_then(|info| info.exported_enums.get(local_id).cloned());
      let variable = CompatibilityPlugin::update_nested_binding_declaration(parser, local_id);
      let this_free =
        local_export_this_free(parser, local_id, variable.as_ref().unwrap_or(local_id));

      let range = DependencyRange::from(statement_span);
      let loc = parser.to_dependency_location(range);
      BoxDependency::new(ESMExportSpecifierDependency::new(
        export_name.clone(),
        if let Some(variable) = variable {
          variable
        } else {
          local_id.clone()
        },
        const_value,
        enum_value,
        this_free,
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
    let star_exports = if let Some(export_name) = export_name {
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
      Some(parser.build_info.all_star_exports.clone())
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
      star_exports,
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
    let identifier = match expr_data {
      ExportDefaultDeclarationKindData::Expr(expression) => expression.as_identifier_reference(ast),
      _ => None,
    };
    let binding = identifier.map(|identifier| {
      let resolution = parser
        .definitions_db
        .semantic_context
        .identifier_resolution(parser.ast, identifier);
      let state = parser
        .definitions_db
        .resolve_identifier(parser.ast, identifier, resolution);
      (identifier, resolution.symbol(), state)
    });
    let identifier_state = binding.and_then(|(_, _, state)| state);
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
            CommentKind::Block => format!("/*{}*/", c.text),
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
          format!(
            "{}function{} ",
            if f.r#async(ast) { "async " } else { "" },
            if f.generator(ast) { "*" } else { "" },
          ),
          format!(
            r#"({}"#,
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
      ExportDefaultDeclarationKindData::Expr(_)
        if parser.compiler_options.optimization.concatenate_modules && comment.is_empty() =>
      {
        binding.and_then(|(identifier, symbol, state)| {
          reusable_default_export_local(parser, identifier, symbol?, state?, statement_span)
        })
      }
      _ => None,
    };
    if matches!(declaration, Some(DeclarationId::Local(_))) {
      // The local is initialized before this read. Keep InnerGraph usage tracking
      // without wrapping an expression that concatenation can remove.
      parser
        .inner_graph
        .remove_statement_pure_part(parser.active_synthetic_ast, statement.0.node_id());
    }
    let const_value = match expr_data {
      ExportDefaultDeclarationKindData::Expr(expression) => {
        if identifier.is_some() {
          identifier_state
            .and_then(|state| {
              parser.get_variable_tag_data::<ConstValueData>(state, INLINABLE_CONST_TAG)
            })
            .map(|data| data.value.clone())
        } else {
          to_evaluated_inlinable_value(&parser.evaluate_expression(expression))
            .map(ConstValue::Inlinable)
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
      const_value,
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
