use std::{
  borrow::Cow,
  sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
  },
};

use rspack_core::{
  DeferredPureCheck, Dependency, DependencyRange, ModuleDependency, SideEffectsBailoutItemWithSpan,
};
use rspack_intern::{AtomRef, AtomSet};
use rspack_util::{
  SpanExt,
  swc::{AstSubRangeExt, RspackComments},
};
use rustc_hash::FxHashSet;
use swc_next_ecma_ast::{
  Argument, ArrowFunctionBodyData, ArrowFunctionExpression, Ast, BindingPattern,
  BindingPatternData, CallExpression, Class, ClassElement, ClassElementData, CommentKind, Decl,
  DeclData, ExportDefaultDeclarationKindData, Expr, ExprData, ForStatementInitData,
  FormalParameterItemData, FormalParameterPatternData, Function, GetSpan, ModuleExportName,
  ModuleExportNameData, NodeKindData, ObjectPropertyKindData, Program, PropertyKey,
  PropertyKeyData, PropertyKind, ScopeId, SourceType, Span, Stmt, StmtData, SubRange,
  UnaryOperator, VariableDeclaration as AstVariableDeclaration, VariableKind,
};
use swc_next_ecma_semantic::Semantic;

use super::{
  common_js_side_effects_analysis::{
    CommonJsExports, ExportsEffect, exports_effect, is_plain_object_literal,
  },
  side_effects_analysis::{SideEffectsContext, may_have_side_effects, pure_global_call_arguments},
};
use crate::{
  Atom, JS_DEFAULT_KEYWORD, JavascriptParserPlugin,
  dependency::ESMImportSideEffectDependency,
  parser_plugin::esm_import_dependency_parser_plugin::{ESM_SPECIFIER_TAG, ESMSpecifierData},
  visitors::{JavascriptParser, TagInfoData, formal_parameters_are_simple_identifiers},
};

static PURE_COMMENTS: LazyLock<regex::Regex> = LazyLock::new(|| {
  regex::Regex::new("(?s)^\\s*(#|@)__PURE__(?:\\s|$)").expect("Should create the regex")
});

pub struct SideEffectsParserPlugin {
  analyze_side_effects_free: bool,
  cjs_module_exports_plain_object: AtomicBool,
}

impl SideEffectsParserPlugin {
  pub fn new(analyze_side_effects_free: bool) -> Self {
    Self {
      analyze_side_effects_free,
      cjs_module_exports_plain_object: AtomicBool::new(true),
    }
  }

  fn module_eval_checker(&self) -> PureChecker<'_> {
    PureChecker::module_eval(
      self.analyze_side_effects_free,
      &self.cjs_module_exports_plain_object,
    )
  }
}

fn atom_from_binding(ast: &Ast<'_>, ident: swc_next_ecma_ast::BindingIdentifier) -> Atom {
  Atom::from(ast.get_utf8(ident.name(ast)))
}

fn module_export_name<'ast>(ast: &'ast Ast<'_>, name: ModuleExportName) -> Cow<'ast, str> {
  match ast.module_export_name_data(name) {
    ModuleExportNameData::IdentifierName(identifier) => {
      Cow::Borrowed(ast.get_utf8(identifier.name(ast)))
    }
    ModuleExportNameData::StringLiteral(string) => {
      ast.get_wtf8(string.value(ast)).to_string_lossy()
    }
  }
}

fn has_no_side_effects_notation(comments: &RspackComments<'_>, span: Span) -> bool {
  comments.has_flag(span.start, "NO_SIDE_EFFECTS")
}

fn expr_ctx<'a, 'parser>(
  parser: &'a JavascriptParser<'parser>,
  is_unresolved_ref_safe: bool,
) -> SideEffectsContext<'a, 'parser> {
  SideEffectsContext::new(
    parser.ast(),
    parser.active_semantic(),
    is_unresolved_ref_safe,
    !parser.is_in_fragment(),
  )
}

fn has_pure_comment(comments: RspackComments<'_>, pos: u32) -> bool {
  comments
    .attached_to(pos)
    .any(|comment| comment.kind == CommentKind::Block && PURE_COMMENTS.is_match(comment.text))
}

fn top_level_scope(ast: &Ast<'_>) -> ScopeId {
  match ast.source_type() {
    SourceType::Script => ScopeId::ROOT,
    SourceType::Module | SourceType::CommonJs => ScopeId::MODULE,
    SourceType::Unambiguous => unreachable!("parser should resolve unambiguous source type"),
  }
}

fn collect_defined_configured_side_effects_free(
  ast: &Ast<'_>,
  program: Program,
  configured: &[String],
  semantic: &Semantic<'_>,
) -> AtomSet {
  let scope = top_level_scope(ast);
  let configured_names = configured
    .iter()
    .map(String::as_str)
    .collect::<FxHashSet<_>>();
  let mut defined = configured
    .iter()
    .filter(|name| semantic.binding(scope, name.as_bytes()).is_some())
    .map(|name| Atom::from(name.as_str()))
    .collect::<AtomSet>();
  if configured_names.is_empty() {
    return defined;
  }
  for statement in ast.nodes(program.body(ast)) {
    match ast.stmt_data(statement) {
      StmtData::ExportNamedDeclaration(export) if export.source(ast).is_none() => {
        for specifier in ast.nodes(export.specifiers(ast)) {
          let exported = module_export_name(ast, specifier.exported(ast));
          if !configured_names.contains(exported.as_ref()) {
            continue;
          }
          let local = module_export_name(ast, specifier.local(ast));
          if semantic.binding(scope, local.as_bytes()).is_some() {
            defined.insert(Atom::from(exported));
          }
        }
      }
      StmtData::ExportDefaultDeclaration(export) if configured_names.contains("default") => {
        let is_function = match ast.export_default_declaration_kind_data(export.declaration(ast)) {
          ExportDefaultDeclarationKindData::Function(_) => true,
          ExportDefaultDeclarationKindData::Expr(expression) => matches!(
            ast.expr_data(expression),
            ExprData::Function(_) | ExprData::ArrowFunctionExpression(_)
          ),
          _ => false,
        };
        if is_function {
          defined.insert(JS_DEFAULT_KEYWORD.clone());
        }
      }
      _ => {}
    }
  }
  defined
}

fn collect_annotation_from_variable(
  ast: &Ast<'_>,
  comments: &RspackComments<'_>,
  variable: AstVariableDeclaration,
  container_span: Option<Span>,
  side_effects_free: &mut AtomSet,
) {
  if variable.kind(ast) != VariableKind::Const || variable.declarators(ast).len() != 1 {
    return;
  }
  let Some(declarator) = ast.first(variable.declarators(ast)) else {
    return;
  };
  let BindingPatternData::BindingIdentifier(identifier) =
    ast.binding_pattern_data(declarator.id(ast))
  else {
    return;
  };
  let Some(initializer) = declarator.init(ast) else {
    return;
  };
  if !matches!(
    ast.expr_data(initializer),
    ExprData::Function(_) | ExprData::ArrowFunctionExpression(_)
  ) {
    return;
  }
  if has_no_side_effects_notation(comments, variable.span(ast))
    || has_no_side_effects_notation(comments, initializer.span(ast))
    || container_span.is_some_and(|span| has_no_side_effects_notation(comments, span))
  {
    side_effects_free.insert(atom_from_binding(ast, identifier));
  }
}

fn collect_pure_annotations(
  ast: &Ast<'_>,
  comments: &RspackComments<'_>,
  program: Program,
) -> AtomSet {
  let mut side_effects_free = AtomSet::default();
  for statement in ast.nodes(program.body(ast)) {
    match ast.stmt_data(statement) {
      StmtData::Declaration(declaration) => match ast.decl_data(declaration) {
        DeclData::Function(function) => {
          if has_no_side_effects_notation(comments, function.span(ast))
            && let Some(identifier) = function.id(ast)
          {
            side_effects_free.insert(atom_from_binding(ast, identifier));
          }
        }
        DeclData::VariableDeclaration(variable) => {
          collect_annotation_from_variable(ast, comments, variable, None, &mut side_effects_free)
        }
        _ => {}
      },
      StmtData::ExportNamedDeclaration(export) => {
        let Some(declaration) = export.declaration(ast) else {
          continue;
        };
        match ast.decl_data(declaration) {
          DeclData::Function(function) => {
            if (has_no_side_effects_notation(comments, export.span(ast))
              || has_no_side_effects_notation(comments, function.span(ast)))
              && let Some(identifier) = function.id(ast)
            {
              side_effects_free.insert(atom_from_binding(ast, identifier));
            }
          }
          DeclData::VariableDeclaration(variable) => collect_annotation_from_variable(
            ast,
            comments,
            variable,
            Some(export.span(ast)),
            &mut side_effects_free,
          ),
          _ => {}
        }
      }
      StmtData::ExportDefaultDeclaration(export) => {
        match ast.export_default_declaration_kind_data(export.declaration(ast)) {
          ExportDefaultDeclarationKindData::Function(function)
            if has_no_side_effects_notation(comments, export.span(ast))
              || has_no_side_effects_notation(comments, function.span(ast)) =>
          {
            if let Some(identifier) = function.id(ast) {
              side_effects_free.insert(atom_from_binding(ast, identifier));
            }
            side_effects_free.insert(JS_DEFAULT_KEYWORD.clone());
          }
          ExportDefaultDeclarationKindData::Expr(expression) => match ast.expr_data(expression) {
            ExprData::Function(function)
              if has_no_side_effects_notation(comments, export.span(ast))
                || has_no_side_effects_notation(comments, function.span(ast)) =>
            {
              if let Some(identifier) = function.id(ast) {
                side_effects_free.insert(atom_from_binding(ast, identifier));
              }
              side_effects_free.insert(JS_DEFAULT_KEYWORD.clone());
            }
            ExprData::ArrowFunctionExpression(arrow)
              if has_no_side_effects_notation(comments, export.span(ast))
                || has_no_side_effects_notation(comments, arrow.span(ast)) =>
            {
              side_effects_free.insert(JS_DEFAULT_KEYWORD.clone());
            }
            _ => {}
          },
          _ => {}
        }
      }
      _ => {}
    }
  }
  side_effects_free
}

fn mark_side_effects_free(parser: &mut JavascriptParser, name: &str, export_name: Option<&str>) {
  let side_effects_free = parser.build_info.side_effects_free.get_or_insert_default();
  side_effects_free.insert(Atom::from(name));
  if let Some(export_name) = export_name {
    side_effects_free.insert(Atom::from(export_name));
  }
}

fn already_marked_or_duplicate(
  parser: &JavascriptParser,
  name: &str,
  identifier: swc_next_ecma_ast::BindingIdentifier,
) -> bool {
  parser.active_semantic().is_some_and(|semantic| {
    semantic
      .symbol_of(identifier.node_id())
      .is_some_and(|symbol| semantic.declarations(symbol).len() > 1)
  }) || parser
    .build_info
    .side_effects_free
    .as_ref()
    .is_some_and(|side_effects_free| side_effects_free.contains(name))
}

fn try_mark_auto_side_effects_free_variable(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  variable: AstVariableDeclaration,
  export_name: Option<&str>,
) {
  let ast = parser.ast();
  if variable.kind(ast) != VariableKind::Const {
    return;
  }
  let declarators = variable.declarators(ast);
  parser.for_each_node(declarators, |parser, declarator| {
    let ast = parser.ast();
    let BindingPatternData::BindingIdentifier(identifier) =
      ast.binding_pattern_data(declarator.id(ast))
    else {
      return;
    };
    let name = ast.get_utf8(identifier.name(ast));
    if already_marked_or_duplicate(parser, name, identifier) {
      return;
    }
    let Some(initializer) = declarator.init(ast) else {
      return;
    };
    let is_side_effects_free = match ast.expr_data(initializer) {
      ExprData::Function(function) => {
        is_side_effects_free_function_body(parser, analyze_side_effects_free, function)
      }
      ExprData::ArrowFunctionExpression(arrow) => {
        is_side_effects_free_arrow_body(parser, analyze_side_effects_free, arrow)
      }
      _ => false,
    };
    if is_side_effects_free {
      mark_side_effects_free(parser, name, export_name);
    }
  });
}

fn try_mark_auto_side_effects_free_decl(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  declaration: Decl,
  export_name: Option<&str>,
) {
  let ast = parser.ast();
  match ast.decl_data(declaration) {
    DeclData::Function(function) => {
      let Some(identifier) = function.id(ast) else {
        return;
      };
      let name = ast.get_utf8(identifier.name(ast));
      if !already_marked_or_duplicate(parser, name, identifier)
        && is_side_effects_free_function_body(parser, analyze_side_effects_free, function)
      {
        mark_side_effects_free(parser, name, export_name);
      }
    }
    DeclData::VariableDeclaration(variable) => try_mark_auto_side_effects_free_variable(
      parser,
      analyze_side_effects_free,
      variable,
      export_name,
    ),
    _ => {}
  }
}

fn mark_auto_side_effects_free_program(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  program: Program,
) {
  let body = program.body(parser.ast());
  parser.for_each_node(body, |parser, statement| {
    let ast = parser.ast();
    match ast.stmt_data(statement) {
      StmtData::Declaration(declaration) => {
        try_mark_auto_side_effects_free_decl(parser, analyze_side_effects_free, declaration, None)
      }
      StmtData::ExportNamedDeclaration(export) => {
        if let Some(declaration) = export.declaration(ast) {
          try_mark_auto_side_effects_free_decl(
            parser,
            analyze_side_effects_free,
            declaration,
            None,
          );
        }
      }
      StmtData::ExportDefaultDeclaration(export) => {
        match ast.export_default_declaration_kind_data(export.declaration(ast)) {
          ExportDefaultDeclarationKindData::Function(function) => {
            let Some(identifier) = function.id(ast) else {
              return;
            };
            let name = ast.get_utf8(identifier.name(ast));
            if !already_marked_or_duplicate(parser, name, identifier)
              && is_side_effects_free_function_body(parser, analyze_side_effects_free, function)
            {
              mark_side_effects_free(parser, name, Some("default"));
            }
          }
          ExportDefaultDeclarationKindData::Expr(expression) => {
            if let ExprData::Function(function) = ast.expr_data(expression)
              && let Some(identifier) = function.id(ast)
            {
              let name = ast.get_utf8(identifier.name(ast));
              if !already_marked_or_duplicate(parser, name, identifier)
                && is_side_effects_free_function_body(parser, analyze_side_effects_free, function)
              {
                mark_side_effects_free(parser, name, Some("default"));
              }
            }
          }
          _ => {}
        }
      }
      _ => {}
    }
  });
}

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for SideEffectsParserPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, program: Program) -> Option<bool> {
    parser.build_info.side_effects_free = None;
    parser.build_info.deferred_pure_checks.clear();

    if self.analyze_side_effects_free {
      let ast = parser.ast();
      let comments = parser.comments();
      let detected = collect_pure_annotations(ast, &comments, program);
      if !detected.is_empty() {
        parser
          .build_info
          .side_effects_free
          .get_or_insert_default()
          .extend(detected);
      }

      if let Some(configured) = &parser.javascript_options.side_effects_free
        && let Some(semantic) = parser.active_semantic()
      {
        let defined =
          collect_defined_configured_side_effects_free(parser.ast(), program, configured, semantic);
        if !defined.is_empty() {
          parser
            .build_info
            .side_effects_free
            .get_or_insert_default()
            .extend(defined);
        }
      }

      loop {
        let previous_len = parser
          .build_info
          .side_effects_free
          .as_ref()
          .map_or(0, |side_effects_free| side_effects_free.len());
        mark_auto_side_effects_free_program(parser, self.analyze_side_effects_free, program);
        let next_len = parser
          .build_info
          .side_effects_free
          .as_ref()
          .map_or(0, |side_effects_free| side_effects_free.len());
        if next_len == previous_len {
          break;
        }
      }
    }
    None
  }

  fn module_declaration(&self, parser: &mut JavascriptParser<'p>, statement: Stmt) -> Option<bool> {
    let ast = parser.ast();
    match ast.stmt_data(statement) {
      StmtData::ExportDefaultDeclaration(export) => {
        if let ExportDefaultDeclarationKindData::Expr(expression) =
          ast.export_default_declaration_kind_data(export.declaration(ast))
        {
          let export_span = export.span(ast);
          let mut callees = Vec::new();
          if !self
            .module_eval_checker()
            .is_pure_expr(parser, expression, Some(&mut callees))
          {
            set_side_effects_bailout(parser, export_span, "ExportDefaultExpr");
          } else {
            process_deferred_callees(parser, callees, "ExportDefaultExpr");
          }
        }
      }
      StmtData::ExportNamedDeclaration(export) => {
        if let Some(declaration) = export.declaration(ast) {
          let decl_span = declaration.span(ast);
          let mut callees = Vec::new();
          if !self
            .module_eval_checker()
            .is_pure_decl(parser, declaration, Some(&mut callees))
          {
            set_side_effects_bailout(parser, decl_span, "Decl");
          }
          if parser.side_effects_item.is_none() {
            process_deferred_callees(parser, callees, "Decl");
          }
        }
      }
      _ => {}
    }
    None
  }

  fn statement(&self, parser: &mut JavascriptParser<'p>, statement: Stmt) -> Option<bool> {
    if parser.is_top_level_scope() {
      self.analyze_stmt_side_effects(statement, parser);
    }
    None
  }

  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    if !self.analyze_side_effects_free {
      return None;
    }
    let mut not_defined = Vec::new();
    if let Some(configured) = &parser.javascript_options.side_effects_free {
      let defined = parser.build_info.side_effects_free.as_ref();
      for name in configured {
        if !defined.is_some_and(|defined| defined.contains(name)) {
          not_defined.push(name.as_str());
        }
      }
      not_defined.sort_unstable();
    }
    if !not_defined.is_empty() {
      if let Some(side_effects_free) = parser.build_info.side_effects_free.as_mut() {
        for name in &not_defined {
          side_effects_free.remove(*name);
        }
      }
      let resource = parser.resource_data.resource();
      parser.add_warning(rspack_error::Diagnostic::warn(
        "PURE_FUNCTION_NOT_FOUND".into(),
        format!(
          "Following pure functions are not found in {resource}:\n[{}]\nRemove it from `module.rules[*].parser.pureFunctions`",
          not_defined
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
        ),
      ));
    }
    None
  }
}

fn set_side_effects_bailout(parser: &mut JavascriptParser, span: Span, kind: &str) {
  let range = DependencyRange::from(span);
  let location = parser.to_dependency_location(range);
  parser.side_effects_item = Some(SideEffectsBailoutItemWithSpan::new(
    range,
    location,
    kind.into(),
  ));
}

fn process_deferred_callees(parser: &mut JavascriptParser, callees: Vec<(Atom, Span)>, kind: &str) {
  for (callee, span) in callees {
    if let Some(deferred_check) = try_extract_deferred_check(parser, &callee, span) {
      parser
        .build_info
        .deferred_pure_checks
        .insert(deferred_check);
    } else {
      set_side_effects_bailout(parser, span, kind);
      break;
    }
  }
}

enum ExplicitSideEffectsFreeCallee {
  Direct,
  Deferred,
  Invalid,
  NotMarked,
}

fn resolve_explicit_side_effects_free_callee(
  parser: &mut JavascriptParser,
  identifier: swc_next_ecma_ast::IdentifierReference,
  ident: &str,
  span: Span,
  allow_unresolved_marked: bool,
) -> ExplicitSideEffectsFreeCallee {
  let is_marked = parser
    .build_info
    .side_effects_free
    .as_ref()
    .is_some_and(|side_effects_free| side_effects_free.contains(ident));
  if !is_marked {
    return ExplicitSideEffectsFreeCallee::NotMarked;
  }

  if try_extract_deferred_check(parser, ident, span).is_some() {
    let is_user_configured = parser
      .javascript_options
      .side_effects_free
      .as_ref()
      .is_some_and(|names| names.iter().any(|name| name == ident));
    if !is_user_configured {
      return ExplicitSideEffectsFreeCallee::Deferred;
    }
  }

  if let Some(semantic) = parser.active_semantic() {
    let reference = semantic
      .reference_of(identifier.node_id())
      .map(|reference| semantic.reference(reference));
    return match reference {
      Some(reference) if reference.symbol.is_some() => {
        if reference
          .symbol
          .is_some_and(|symbol| semantic.scope_of_symbol(symbol) == top_level_scope(parser.ast()))
        {
          ExplicitSideEffectsFreeCallee::Direct
        } else {
          ExplicitSideEffectsFreeCallee::Invalid
        }
      }
      _ if allow_unresolved_marked => ExplicitSideEffectsFreeCallee::Direct,
      _ => ExplicitSideEffectsFreeCallee::Invalid,
    };
  }

  // Separately parsed replacement expressions resolve names in the caller's environment.
  if let Some((declared_scope, is_free)) = parser
    .get_variable_info(ident)
    .map(|info| (info.declared_scope, info.is_free()))
  {
    if !is_free && declared_scope == parser.definitions_db.current_scope() {
      return ExplicitSideEffectsFreeCallee::Direct;
    }
    return ExplicitSideEffectsFreeCallee::Invalid;
  }
  if allow_unresolved_marked {
    ExplicitSideEffectsFreeCallee::Direct
  } else {
    ExplicitSideEffectsFreeCallee::Invalid
  }
}

fn try_extract_deferred_check<'key>(
  parser: &mut JavascriptParser,
  ident: impl Into<AtomRef<'key>>,
  span: Span,
) -> Option<DeferredPureCheck> {
  let info = parser.get_variable_info(ident)?;
  let tag_info_id = info.tag_info?;
  let tag_info = parser.definitions_db.expect_get_tag_info(tag_info_id);
  if tag_info.tag != ESM_SPECIFIER_TAG {
    return None;
  }
  let data = ESMSpecifierData::downcast_ref(tag_info.data.as_deref()?);
  parser
    .get_dependencies()
    .iter()
    .find(|dependency| {
      let Some(dependency) = dependency.downcast_ref::<ESMImportSideEffectDependency>() else {
        return false;
      };
      dependency.request() == data.source && data.attributes.as_ref() == dependency.get_attributes()
    })
    .map(|dependency| DeferredPureCheck {
      atom: data
        .ids
        .first()
        .cloned()
        .unwrap_or_else(|| data.name.clone()),
      dep_id: *dependency.id(),
      start: span.real_lo(),
      end: span.real_hi(),
    })
}

fn evaluated_expression_is_pure(parser: &mut JavascriptParser, expression: Expr) -> bool {
  !parser
    .evaluate_expression(expression)
    .could_have_side_effects()
}

fn is_free_variable(parser: &mut JavascriptParser, name: &str) -> bool {
  parser
    .get_variable_info(name)
    .is_none_or(|info| info.is_free())
}

#[derive(Clone, Copy)]
enum PureCheckMode<'a> {
  /// Conservative expression purity shared with `inner_graph` and function-body analysis.
  Strict,
  /// Module-evaluation purity: additionally allows top-level CommonJS export writes and
  /// known pure global calls (including nested inside compound expressions).
  ModuleEval {
    module_exports_plain_object: &'a AtomicBool,
  },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportsWriteScope {
  Statement,
  Initializer,
}

struct PureChecker<'a> {
  analyze_side_effects_free: bool,
  mode: PureCheckMode<'a>,
}

impl<'a> PureChecker<'a> {
  fn strict(analyze_side_effects_free: bool) -> Self {
    Self {
      analyze_side_effects_free,
      mode: PureCheckMode::Strict,
    }
  }

  fn module_eval(
    analyze_side_effects_free: bool,
    module_exports_plain_object: &'a AtomicBool,
  ) -> Self {
    Self {
      analyze_side_effects_free,
      mode: PureCheckMode::ModuleEval {
        module_exports_plain_object,
      },
    }
  }

  fn is_module_eval(&self) -> bool {
    matches!(self.mode, PureCheckMode::ModuleEval { .. })
  }

  fn pure_global_call_arguments(
    &self,
    parser: &JavascriptParser,
    expression: Expr,
  ) -> Option<SubRange<Argument>> {
    if !self.is_module_eval() {
      return None;
    }
    let semantic = parser.active_semantic()?;
    pure_global_call_arguments(parser.ast(), semantic, expression)
  }

  fn arguments_are_pure(
    &self,
    parser: &mut JavascriptParser,
    arguments: SubRange<Argument>,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    parser.all_nodes(arguments, |parser, argument| {
      argument
        .as_expr(parser.ast())
        .is_some_and(|expression| self.is_pure_expr(parser, expression, callees.as_deref_mut()))
    })
  }

  fn optional_arguments_are_pure(
    &self,
    parser: &mut JavascriptParser,
    arguments: SubRange<Option<Argument>>,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    parser.all_some_nodes(arguments, |parser, argument| {
      argument
        .as_expr(parser.ast())
        .is_some_and(|expression| self.is_pure_expr(parser, expression, callees.as_deref_mut()))
    })
  }

  fn is_pure_call_expression(
    &self,
    parser: &mut JavascriptParser,
    expression: Expr,
    call: CallExpression,
    callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    let ast = parser.ast();
    let callee = call.callee(ast);
    let arguments = call.arguments(ast);
    let expr_start = expression.span(ast).start;
    let callee_span = callee.span(ast);
    let comments = parser.comments();
    if has_pure_comment(comments, expr_start) || has_pure_comment(comments, callee_span.start) {
      return self.arguments_are_pure(parser, arguments, callees);
    }

    if let Some(arguments) = self.pure_global_call_arguments(parser, expression) {
      return self.arguments_are_pure(parser, arguments, callees);
    }

    if self.analyze_side_effects_free
      && let Some(identifier) = callee.as_identifier_reference(ast)
    {
      let name = ast.get_utf8(identifier.name(ast));
      match resolve_explicit_side_effects_free_callee(
        parser,
        identifier,
        name,
        callee_span,
        callees.is_none(),
      ) {
        ExplicitSideEffectsFreeCallee::Direct => {
          return self.arguments_are_pure(parser, arguments, callees);
        }
        ExplicitSideEffectsFreeCallee::Deferred => {
          let Some(callees) = callees else {
            return false;
          };
          callees.push((Atom::from(name), callee_span));
          return self.arguments_are_pure(parser, arguments, Some(callees));
        }
        ExplicitSideEffectsFreeCallee::Invalid => return false,
        ExplicitSideEffectsFreeCallee::NotMarked => {}
      }

      if let Some(callees) = callees {
        callees.push((Atom::from(name), callee_span));
        return self.arguments_are_pure(parser, arguments, Some(callees));
      }
    }

    !may_have_side_effects(expression, expr_ctx(parser, false))
  }

  fn is_pure_property_key(
    &self,
    parser: &mut JavascriptParser,
    key: PropertyKey,
    callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    match parser.ast().property_key_data(key) {
      PropertyKeyData::Expr(expression) => self.is_pure_expr(parser, expression, callees),
      _ => true,
    }
  }

  fn is_own_exports_effect(
    &self,
    parser: &mut JavascriptParser,
    effect: &ExportsEffect,
    scope: ExportsWriteScope,
  ) -> bool {
    let PureCheckMode::ModuleEval {
      module_exports_plain_object,
    } = self.mode
    else {
      return false;
    };
    if parser.is_esm
      || !parser.is_top_level_scope()
      || !is_free_variable(parser, effect.target().root_name())
    {
      return false;
    }
    if matches!(effect, ExportsEffect::DefineProperty { .. })
      && (scope != ExportsWriteScope::Statement || !is_free_variable(parser, "Object"))
    {
      return false;
    }
    match effect.target() {
      CommonJsExports::ExportsMember => true,
      CommonJsExports::ModuleExportsMember => module_exports_plain_object.load(Ordering::Relaxed),
      CommonJsExports::ModuleExports => {
        let ExportsEffect::Assign { value, .. } = effect else {
          return false;
        };
        if !is_plain_object_literal(parser.ast(), *value) {
          module_exports_plain_object.store(false, Ordering::Relaxed);
        }
        true
      }
    }
  }

  fn is_pure_expr_with_exports(
    &self,
    parser: &mut JavascriptParser,
    expression: Expr,
    scope: ExportsWriteScope,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    if !self.is_module_eval() {
      return self.is_pure_expr(parser, expression, callees);
    }

    let ast = parser.ast();
    match ast.expr_data(expression) {
      ExprData::SequenceExpression(sequence) => {
        let expressions = sequence.expressions(ast);
        return parser.all_nodes(expressions, |parser, expression| {
          self.is_pure_expr_with_exports(parser, expression, scope, callees.as_deref_mut())
        });
      }
      ExprData::ParenthesizedExpression(parenthesized) => {
        let inner = parenthesized.expression(ast);
        return self.is_pure_expr_with_exports(parser, inner, scope, callees);
      }
      _ => {}
    }

    let effect = exports_effect(ast, expression);
    if let Some(effect) = effect
      && self.is_own_exports_effect(parser, &effect, scope)
    {
      return match effect {
        ExportsEffect::Assign { value, .. } => self.is_pure_expr_with_exports(
          parser,
          value,
          ExportsWriteScope::Initializer,
          callees.as_deref_mut(),
        ),
        ExportsEffect::DefineProperty { descriptor, .. } => {
          let properties = descriptor.properties(parser.ast());
          parser.all_nodes(properties, |parser, property| {
            let ast = parser.ast();
            property
              .as_object_property(ast)
              .map(|property| property.value(ast))
              .is_some_and(|operand| self.is_pure_expr(parser, operand, callees.as_deref_mut()))
          })
        }
      };
    }

    self.is_pure_expr(parser, expression, callees)
  }

  #[inline(never)]
  fn is_pure_expr(
    &self,
    parser: &mut JavascriptParser,
    expression: Expr,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    if let Some(result) = parser.plugin_drive().is_pure(parser, expression) {
      return result;
    }

    let ast = parser.ast();
    match ast.expr_data(expression) {
      ExprData::ArrayExpression(array) => {
        let elements = array.elements(ast);
        self.optional_arguments_are_pure(parser, elements, callees)
      }
      ExprData::CallExpression(call) => {
        self.is_pure_call_expression(parser, expression, call, callees)
      }
      ExprData::NewExpression(new_expression) => {
        let arguments = new_expression.arguments(ast);
        if has_pure_comment(parser.comments(), expression.span(ast).start) {
          self.arguments_are_pure(parser, arguments, callees)
        } else if let Some(arguments) = self.pure_global_call_arguments(parser, expression) {
          self.arguments_are_pure(parser, arguments, callees)
        } else {
          !may_have_side_effects(expression, expr_ctx(parser, false))
        }
      }
      ExprData::ChainExpression(_) => {
        if let Some(arguments) = self.pure_global_call_arguments(parser, expression) {
          self.arguments_are_pure(parser, arguments, callees)
        } else {
          !may_have_side_effects(expression, expr_ctx(parser, true))
            || evaluated_expression_is_pure(parser, expression)
        }
      }
      ExprData::ParenthesizedExpression(parenthesized) => {
        let inner = parenthesized.expression(ast);
        self.is_pure_expr(parser, inner, callees)
      }
      ExprData::SequenceExpression(sequence) => {
        let expressions = sequence.expressions(ast);
        parser.all_nodes(expressions, |parser, expr| {
          self.is_pure_expr(parser, expr, callees.as_deref_mut())
        })
      }
      ExprData::TsAsExpression(ts) => {
        let inner = ts.expression(ast);
        self.is_pure_expr(parser, inner, callees)
      }
      ExprData::TsSatisfiesExpression(ts) => {
        let inner = ts.expression(ast);
        self.is_pure_expr(parser, inner, callees)
      }
      ExprData::TsTypeAssertion(ts) => {
        let inner = ts.expression(ast);
        self.is_pure_expr(parser, inner, callees)
      }
      ExprData::TsNonNullExpression(ts) => {
        let inner = ts.expression(ast);
        self.is_pure_expr(parser, inner, callees)
      }
      ExprData::TsInstantiationExpression(ts) => {
        let inner = ts.expression(ast);
        self.is_pure_expr(parser, inner, callees)
      }
      ExprData::Class(class) if self.is_module_eval() => self.is_pure_class(parser, class, callees),
      ExprData::ObjectExpression(object) if self.is_module_eval() => {
        let properties = object.properties(ast);
        parser.all_nodes(properties, |parser, property| {
          let ast = parser.ast();
          let ObjectPropertyKindData::ObjectProperty(property) =
            ast.object_property_kind_data(property)
          else {
            return false;
          };
          if property.shorthand(ast) {
            return true;
          }
          let computed = property.computed(ast);
          let key = property.key(ast);
          let kind = property.kind(ast);
          let method = property.method(ast);
          let value = property.value(ast);
          let key_is_pure =
            !computed || self.is_pure_property_key(parser, key, callees.as_deref_mut());
          key_is_pure
            && (kind != PropertyKind::Init
              || method
              || self.is_pure_expr(parser, value, callees.as_deref_mut()))
        })
      }
      ExprData::UnaryExpression(unary) if self.is_module_eval() => {
        let op = unary.operator(ast);
        let argument = unary.argument(ast);
        match op {
          UnaryOperator::Delete => false,
          UnaryOperator::Typeof => {
            evaluated_expression_is_pure(parser, expression)
              || self.is_pure_expr(parser, argument, callees)
          }
          _ => self.is_pure_expr(parser, argument, callees),
        }
      }
      ExprData::BinaryExpression(_) if self.is_module_eval() => {
        let mut current = expression;
        while let Some(binary) = current.as_binary_expression(parser.ast()) {
          let ast = parser.ast();
          let right = binary.right(ast);
          let left = binary.left(ast);
          if !self.is_pure_expr(parser, right, callees.as_deref_mut()) {
            return false;
          }
          current = left;
        }
        self.is_pure_expr(parser, current, callees)
      }
      ExprData::LogicalExpression(_) if self.is_module_eval() => {
        if evaluated_expression_is_pure(parser, expression) {
          return true;
        }
        let mut current = expression;
        while let Some(logical) = current.as_logical_expression(parser.ast()) {
          let ast = parser.ast();
          let right = logical.right(ast);
          let left = logical.left(ast);
          if !self.is_pure_expr(parser, right, callees.as_deref_mut()) {
            return false;
          }
          current = left;
        }
        self.is_pure_expr(parser, current, callees)
      }
      ExprData::ConditionalExpression(mut conditional) if self.is_module_eval() => loop {
        let ast = parser.ast();
        let test = conditional.test(ast);
        let consequent = conditional.consequent(ast);
        let alternate = conditional.alternate(ast);
        let eval_test = parser.evaluate_expression(test);
        if !eval_test.could_have_side_effects()
          && !eval_test.is_conditional()
          && let Some(branch) = eval_test.as_bool()
        {
          let chosen = if branch { consequent } else { alternate };
          if let ExprData::ConditionalExpression(next) = parser.ast().expr_data(chosen) {
            conditional = next;
            continue;
          }
          return self.is_pure_expr(parser, chosen, callees);
        }
        if eval_test.could_have_side_effects()
          && !self.is_pure_expr(parser, test, callees.as_deref_mut())
        {
          return false;
        }
        if !self.is_pure_expr(parser, consequent, callees.as_deref_mut()) {
          return false;
        }
        if let ExprData::ConditionalExpression(next) = parser.ast().expr_data(alternate) {
          conditional = next;
          continue;
        }
        return self.is_pure_expr(parser, alternate, callees);
      },
      _ => {
        !may_have_side_effects(expression, expr_ctx(parser, true))
          || evaluated_expression_is_pure(parser, expression)
      }
    }
  }

  fn is_pure_class_member(
    &self,
    parser: &mut JavascriptParser,
    member: ClassElement,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    let ast = parser.ast();
    match ast.class_element_data(member) {
      ClassElementData::MethodDefinition(method) => {
        let key = method.key(ast);
        self.is_pure_property_key(parser, key, callees)
      }
      ClassElementData::TsMethodDefinition(method) => {
        let key = method.key(ast);
        self.is_pure_property_key(parser, key, callees)
      }
      ClassElementData::PropertyDefinition(property) => {
        let key = property.key(ast);
        let is_static = property.r#static(ast);
        let value = property.value(ast);
        if !self.is_pure_property_key(parser, key, callees.as_deref_mut()) {
          return false;
        }
        !is_static || value.is_none_or(|value| self.is_pure_expr(parser, value, callees))
      }
      ClassElementData::StaticBlock(_) => false,
      ClassElementData::TsIndexSignature(_) => true,
    }
  }

  fn is_pure_class(
    &self,
    parser: &mut JavascriptParser,
    class: Class,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    let ast = parser.ast();
    let super_class = class.super_class(ast);
    let body = class.body(ast).body(ast);
    if let Some(super_class) = super_class
      && !self.is_pure_expr(parser, super_class, callees.as_deref_mut())
    {
      return false;
    }

    parser.all_nodes(body, |parser, member| {
      self.is_pure_class_member(parser, member, callees.as_deref_mut())
    })
  }

  fn is_pure_decl(
    &self,
    parser: &mut JavascriptParser,
    declaration: Decl,
    callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    match parser.ast().decl_data(declaration) {
      DeclData::Class(class) => self.is_pure_class(parser, class, callees),
      DeclData::Function(_) => true,
      DeclData::VariableDeclaration(variable) => self.is_pure_var_decl(parser, variable, callees),
      DeclData::TsFunction(_)
      | DeclData::TsTypeAliasDeclaration(_)
      | DeclData::TsInterfaceDeclaration(_)
      | DeclData::TsGlobalDeclaration(_) => true,
      _ => false,
    }
  }

  fn is_pure_var_decl(
    &self,
    parser: &mut JavascriptParser,
    variable: AstVariableDeclaration,
    mut callees: Option<&mut Vec<(Atom, Span)>>,
  ) -> bool {
    let ast = parser.ast();
    if matches!(
      variable.kind(ast),
      VariableKind::Using | VariableKind::AwaitUsing
    ) {
      return false;
    }
    let declarators = variable.declarators(ast);
    parser.all_nodes(declarators, |parser, declarator| {
      let ast = parser.ast();
      let init = declarator.init(ast);
      let pure_binding = match ast.binding_pattern_data(declarator.id(ast)) {
        BindingPatternData::BindingIdentifier(_) => true,
        BindingPatternData::ArrayPattern(array) => {
          init.is_some_and(|initializer| initializer.as_array_expression(ast).is_some())
            && ast
              .optional_nodes(array.elements(ast))
              .flatten()
              .all(|element| {
                matches!(
                  ast.binding_pattern_data(element),
                  BindingPatternData::BindingIdentifier(_)
                )
              })
            && array.rest(ast).is_none_or(|rest| {
              matches!(
                ast.binding_pattern_data(rest.argument(ast)),
                BindingPatternData::BindingIdentifier(_)
              )
            })
        }
        _ => false,
      };
      pure_binding
        && init.is_none_or(|initializer| {
          self.is_pure_expr_with_exports(
            parser,
            initializer,
            ExportsWriteScope::Initializer,
            callees.as_deref_mut(),
          )
        })
    })
  }
}

pub fn is_pure_expression(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  expression: Expr,
  callees: Option<&mut Vec<(Atom, Span)>>,
) -> bool {
  PureChecker::strict(analyze_side_effects_free).is_pure_expr(parser, expression, callees)
}

pub fn is_pure_pat(ast: &Ast<'_>, pattern: BindingPattern) -> bool {
  match ast.binding_pattern_data(pattern) {
    BindingPatternData::BindingIdentifier(_) | BindingPatternData::BindingRestElement(_) => true,
    BindingPatternData::ArrayPattern(array) => ast
      .optional_nodes(array.elements(ast))
      .flatten()
      .all(|element| is_pure_pat(ast, element)),
    BindingPatternData::SimpleAssignmentTarget(target) => {
      target.as_identifier_reference(ast).is_some()
    }
    BindingPatternData::AssignmentPattern(_) | BindingPatternData::ObjectPattern(_) => false,
  }
}

pub fn is_pure_function(parser: &JavascriptParser, function: Function) -> bool {
  let ast = parser.ast();
  let parameters = function.params(ast);
  for item in ast.nodes(parameters.items(ast)) {
    let FormalParameterItemData::FormalParameter(parameter) = ast.formal_parameter_item_data(item)
    else {
      return false;
    };
    if parameter.initializer(ast).is_some() {
      return false;
    }
    let pattern = match ast.formal_parameter_pattern_data(parameter.pattern(ast)) {
      FormalParameterPatternData::BindingIdentifier(node) => {
        BindingPattern::BindingIdentifier(node)
      }
      FormalParameterPatternData::ArrayPattern(node) => BindingPattern::ArrayPattern(node),
      FormalParameterPatternData::ObjectPattern(node) => BindingPattern::ObjectPattern(node),
    };
    if !is_pure_pat(ast, pattern) {
      return false;
    }
  }
  true
}

pub fn is_pure_class_member(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  member: ClassElement,
  callees: Option<&mut Vec<(Atom, Span)>>,
) -> bool {
  PureChecker::strict(analyze_side_effects_free).is_pure_class_member(parser, member, callees)
}

pub fn is_pure_class(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  class: Class,
  callees: Option<&mut Vec<(Atom, Span)>>,
) -> bool {
  PureChecker::strict(analyze_side_effects_free).is_pure_class(parser, class, callees)
}

pub fn is_pure_decl(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  declaration: Decl,
  callees: Option<&mut Vec<(Atom, Span)>>,
) -> bool {
  PureChecker::strict(analyze_side_effects_free).is_pure_decl(parser, declaration, callees)
}

fn stmt_may_have_side_effects(parser: &JavascriptParser, statement: Stmt) -> bool {
  let ast = parser.ast();
  let expr_ctx = expr_ctx(parser, true);
  match ast.stmt_data(statement) {
    StmtData::EmptyStatement(_) => false,
    StmtData::ExpressionStatement(expression) => {
      may_have_side_effects(expression.expression(ast), expr_ctx)
    }
    StmtData::ReturnStatement(return_statement) => return_statement
      .argument(ast)
      .is_some_and(|argument| may_have_side_effects(argument, expr_ctx)),
    StmtData::Declaration(declaration) => match ast.decl_data(declaration) {
      DeclData::VariableDeclaration(variable) => {
        if matches!(
          variable.kind(ast),
          VariableKind::Using | VariableKind::AwaitUsing
        ) {
          return true;
        }
        ast.nodes(variable.declarators(ast)).any(|declarator| {
          !matches!(
            ast.binding_pattern_data(declarator.id(ast)),
            BindingPatternData::BindingIdentifier(_)
          ) || declarator
            .init(ast)
            .is_some_and(|initializer| may_have_side_effects(initializer, expr_ctx))
        })
      }
      _ => true,
    },
    _ => true,
  }
}

fn is_side_effects_free_stmt(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  statement: Stmt,
) -> bool {
  if !stmt_may_have_side_effects(parser, statement) {
    return true;
  }

  let ast = parser.ast();
  match ast.stmt_data(statement) {
    StmtData::EmptyStatement(_) => true,
    StmtData::ExpressionStatement(expression) => {
      let expr = expression.expression(ast);
      is_pure_expression(parser, analyze_side_effects_free, expr, None)
    }
    StmtData::ReturnStatement(return_statement) => {
      let argument = return_statement.argument(ast);
      argument.is_none_or(|argument| {
        is_pure_expression(parser, analyze_side_effects_free, argument, None)
      })
    }
    StmtData::Declaration(declaration) => match ast.decl_data(declaration) {
      DeclData::VariableDeclaration(variable) => {
        PureChecker::strict(analyze_side_effects_free).is_pure_var_decl(parser, variable, None)
      }
      _ => false,
    },
    _ => false,
  }
}

fn is_side_effects_free_function_body(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  function: Function,
) -> bool {
  let ast = parser.ast();
  if !formal_parameters_are_simple_identifiers(ast, function.params(ast)) {
    return false;
  }
  let body = function.body(ast).body(ast);
  parser.all_nodes(body, |parser, statement| {
    is_side_effects_free_stmt(parser, analyze_side_effects_free, statement)
  })
}

fn is_side_effects_free_arrow_body(
  parser: &mut JavascriptParser,
  analyze_side_effects_free: bool,
  arrow: ArrowFunctionExpression,
) -> bool {
  let ast = parser.ast();
  if !formal_parameters_are_simple_identifiers(ast, arrow.params(ast)) {
    return false;
  }
  match ast.arrow_function_body_data(arrow.body(ast)) {
    ArrowFunctionBodyData::FunctionBody(body) => {
      let statements = body.body(ast);
      parser.all_nodes(statements, |parser, statement| {
        is_side_effects_free_stmt(parser, analyze_side_effects_free, statement)
      })
    }
    ArrowFunctionBodyData::Expr(expression) => {
      is_pure_expression(parser, analyze_side_effects_free, expression, None)
    }
  }
}

impl SideEffectsParserPlugin {
  fn analyze_stmt_side_effects(&self, statement: Stmt, parser: &mut JavascriptParser) {
    if parser.side_effects_item.is_some() {
      return;
    }
    let ast = parser.ast();
    let stmt_span = statement.span(ast);
    let checker = self.module_eval_checker();
    let mut callees = Vec::new();
    let pure = match ast.kind_data(statement.node_id()) {
      NodeKindData::IfStatement(statement) => {
        let test = statement.test(ast);
        checker.is_pure_expr(parser, test, Some(&mut callees))
      }
      NodeKindData::WhileStatement(statement) => {
        let test = statement.test(ast);
        checker.is_pure_expr(parser, test, Some(&mut callees))
      }
      NodeKindData::DoWhileStatement(statement) => {
        let test = statement.test(ast);
        checker.is_pure_expr(parser, test, Some(&mut callees))
      }
      NodeKindData::ForStatement(statement) => {
        let init = statement
          .init(ast)
          .map(|init| ast.for_statement_init_data(init));
        let test = statement.test(ast);
        let update = statement.update(ast);
        let init_pure = init.is_none_or(|init| match init {
          ForStatementInitData::VariableDeclaration(variable) => {
            checker.is_pure_var_decl(parser, variable, Some(&mut callees))
          }
          ForStatementInitData::Expr(expression) => {
            checker.is_pure_expr(parser, expression, Some(&mut callees))
          }
        });
        init_pure
          && test.is_none_or(|test| checker.is_pure_expr(parser, test, Some(&mut callees)))
          && update.is_none_or(|update| checker.is_pure_expr(parser, update, Some(&mut callees)))
      }
      NodeKindData::ExpressionStatement(statement) => {
        let expr = statement.expression(ast);
        checker.is_pure_expr_with_exports(
          parser,
          expr,
          ExportsWriteScope::Statement,
          Some(&mut callees),
        )
      }
      NodeKindData::SwitchStatement(statement) => {
        let discriminant = statement.discriminant(ast);
        let cases = statement.cases(ast);
        checker.is_pure_expr(parser, discriminant, Some(&mut callees))
          && parser.all_nodes(cases, |parser, case| {
            case
              .test(parser.ast())
              .is_none_or(|test| checker.is_pure_expr(parser, test, Some(&mut callees)))
          })
      }
      NodeKindData::Class(statement) => {
        checker.is_pure_class(parser, statement, Some(&mut callees))
      }
      NodeKindData::VariableDeclaration(statement) => {
        checker.is_pure_var_decl(parser, statement, Some(&mut callees))
      }
      NodeKindData::EmptyStatement(_)
      | NodeKindData::LabeledStatement(_)
      | NodeKindData::BlockStatement(_)
      | NodeKindData::Function(_) => true,
      _ => false,
    };
    if !pure {
      set_side_effects_bailout(parser, stmt_span, "Statement");
    } else {
      process_deferred_callees(parser, callees, "Statement");
    }
  }
}
