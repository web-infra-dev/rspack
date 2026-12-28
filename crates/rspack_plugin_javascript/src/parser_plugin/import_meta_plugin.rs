use std::sync::Arc;

use cow_utils::CowUtils;
use itertools::Itertools;
use rspack_core::{
  BoxDependency, ConstDependency, ContextDependency, ContextMode, ContextOptions,
  DependencyCategory, DependencyRange, ImportMeta, ImportMetaKnownProperties,
  ModuleConcatenationBailout, RscMeta, RscModuleType, RuntimeGlobals,
  RuntimeRequirementsDependency, property_access, to_normal_comment,
};
use rspack_error::{Error, Severity};
use rspack_util::{
  SpanExt, concat_string, json_stringify_str,
  swc::{AstSubRangeExt, PropertyKeyValue, classify_property_key},
};
use swc_next_ecma_ast::{
  AssignmentExpression, CallExpression, ChainExpression, Expr, GetSpan, PropertyKeyData, Span,
  UnaryExpression,
};
use url::Url;

use super::{
  JavascriptParserPlugin,
  api_plugin::{
    import_meta_runtime_api_assign, import_meta_runtime_api_call,
    import_meta_runtime_api_from_name, import_meta_runtime_api_from_property,
    import_meta_runtime_api_member, render_import_meta_runtime_api_destructuring,
  },
  import_meta_path::{
    get_import_meta_eval_value, get_import_meta_member_replacement, should_handle_import_meta_path,
  },
};
use crate::{
  Atom,
  dependency::{
    IMPORT_META_RSC_BINDING, ImportMetaResolveContextDependency, ImportMetaResolveDependency,
    ImportMetaResolveHeaderDependency, ImportMetaRscDependency,
  },
  utils::eval::{self, BasicEvaluatedExpression},
  visitors::{
    AllowedMemberTypes, ExportedVariableInfo, HookMemberExpression, JavascriptParser,
    MemberExpressionInfo, RootName, context_reg_exp, create_context_dependency,
    create_traceable_error, expr_name, get_non_optional_member_chain_from_expr,
    member_property_key_to_atom, resolve_call_trailing_comma_range,
  },
};

fn single_quoted_string(value: &str) -> String {
  let json = json_stringify_str(value);
  let escaped = json[1..json.len() - 1].cow_replace('\'', "\\'");
  concat_string!("'", escaped, "'")
}

fn create_import_meta_resolve_context_dependency(
  parser: &mut JavascriptParser,
  param: &BasicEvaluatedExpression,
  range: DependencyRange,
) -> ImportMetaResolveContextDependency {
  let start = range.start;
  let end = range.end;
  let result = create_context_dependency(param, parser);
  let request = result.request();

  let options = ContextOptions {
    mode: ContextMode::Sync,
    recursive: true,
    pattern: context_reg_exp(&result.reg, "", None, parser).into(),
    category: DependencyCategory::Esm,
    request,
    replaces: result.replaces,
    start,
    end,
    ..Default::default()
  };
  let dep = ImportMetaResolveContextDependency::new(options, range, parser.in_try);
  dep.set_critical(result.critical);
  dep
}

#[derive(Clone, Copy)]
struct ImportMetaBuiltinProperty {
  name: &'static str,
  property: ImportMetaKnownProperties,
  type_of: &'static str,
}

static IMPORT_META_BUILTIN_PROPERTIES: &[ImportMetaBuiltinProperty] = &[
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_URL,
    property: ImportMetaKnownProperties::URL,
    type_of: "string",
  },
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_RESOLVE,
    property: ImportMetaKnownProperties::RESOLVE,
    type_of: "function",
  },
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_VERSION,
    property: ImportMetaKnownProperties::WEBPACK,
    type_of: "number",
  },
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_MAIN,
    property: ImportMetaKnownProperties::MAIN,
    type_of: "boolean",
  },
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_FILENAME,
    property: ImportMetaKnownProperties::FILENAME,
    type_of: "string",
  },
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_DIRNAME,
    property: ImportMetaKnownProperties::DIRNAME,
    type_of: "string",
  },
  ImportMetaBuiltinProperty {
    name: expr_name::IMPORT_META_RSPACK_RSC,
    property: ImportMetaKnownProperties::RSPACK_RSC,
    type_of: "object",
  },
];

impl ImportMetaBuiltinProperty {
  fn from_name(name: &str) -> Option<&'static Self> {
    IMPORT_META_BUILTIN_PROPERTIES
      .iter()
      .find(|property| property.name == name)
  }

  fn from_property(property: &str) -> Option<&'static Self> {
    IMPORT_META_BUILTIN_PROPERTIES
      .iter()
      .find(|builtin| builtin.property_name() == property)
  }

  fn property_name(&self) -> &'static str {
    debug_assert!(self.name.starts_with(expr_name::IMPORT_META_PREFIX));
    &self.name[expr_name::IMPORT_META_PREFIX.len()..]
  }

  fn enabled(&self, parser: &JavascriptParser) -> bool {
    if !parser
      .javascript_options
      .import_meta()
      .is_known_property_enabled(self.property)
    {
      return false;
    }

    match self.property {
      ImportMetaKnownProperties::RESOLVE => {
        parser.javascript_options.import_meta_resolve == Some(true)
      }
      ImportMetaKnownProperties::RSPACK_RSC => is_rsc_layer(parser),
      _ => true,
    }
  }

  fn evaluate_typeof(&self, parser: &JavascriptParser) -> Option<&str> {
    if matches!(
      self.property,
      ImportMetaKnownProperties::FILENAME | ImportMetaKnownProperties::DIRNAME
    ) && !should_handle_import_meta_path(parser, self.property)
    {
      return None;
    }
    self.enabled(parser).then_some(self.type_of)
  }

  fn evaluate_identifier<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    start: u32,
    end: u32,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    if !self.enabled(parser) {
      return None;
    }

    match self.property {
      ImportMetaKnownProperties::URL => Some(eval::evaluate_to_string(
        ImportMetaPlugin::import_meta_url(parser),
        start,
        end,
      )),
      ImportMetaKnownProperties::RESOLVE => Some(eval::evaluate_to_identifier(
        expr_name::IMPORT_META_RESOLVE.into(),
        expr_name::IMPORT_META_RESOLVE.into(),
        Some(true),
        start,
        end,
      )),
      ImportMetaKnownProperties::WEBPACK => Some(eval::evaluate_to_number(5_f64, start, end)),
      ImportMetaKnownProperties::FILENAME | ImportMetaKnownProperties::DIRNAME => {
        get_import_meta_eval_value(parser, self.property)
          .map(|value| eval::evaluate_to_string(value, start, end))
      }
      ImportMetaKnownProperties::MAIN | ImportMetaKnownProperties::RSPACK_RSC => None,
      _ => unreachable!("unexpected import.meta builtin property"),
    }
  }

  fn add_typeof_dependency(
    &self,
    parser: &mut JavascriptParser,
    unary_expr: UnaryExpression,
  ) -> Option<bool> {
    let type_of = self.evaluate_typeof(parser)?;
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      unary_expr.span(parser.ast.ast).into(),
      concat_string!("'", type_of, "'").into(),
    )));
    Some(true)
  }

  fn render_destructuring(&self, parser: &mut JavascriptParser, span: Span) -> Option<String> {
    if !self.enabled(parser) {
      return None;
    }

    let property = self.property_name();
    let value = match self.property {
      ImportMetaKnownProperties::URL => {
        let url = ImportMetaPlugin::import_meta_url(parser);
        return Some(concat_string!(property, ": \"", url, "\""));
      }
      ImportMetaKnownProperties::WEBPACK => {
        return Some(concat_string!(
          property,
          ": ",
          ImportMetaPlugin::WEBPACK_VERSION
        ));
      }
      ImportMetaKnownProperties::MAIN => ImportMetaPlugin::import_meta_main(parser),
      ImportMetaKnownProperties::FILENAME | ImportMetaKnownProperties::DIRNAME => {
        get_import_meta_member_replacement(parser, self.property)?
      }
      ImportMetaKnownProperties::RSPACK_RSC => {
        ImportMetaPlugin::process_rspack_rsc_destructuring(parser, span)
      }
      ImportMetaKnownProperties::RESOLVE => return None,
      _ => unreachable!("unexpected import.meta builtin property"),
    };
    Some(concat_string!(property, ": ", value))
  }

  fn member(
    &self,
    parser: &mut JavascriptParser,
    member_expr: HookMemberExpression,
  ) -> Option<bool> {
    if !self.enabled(parser) {
      return None;
    }

    let replacement = match self.property {
      ImportMetaKnownProperties::URL => {
        single_quoted_string(&ImportMetaPlugin::import_meta_url(parser))
      }
      ImportMetaKnownProperties::WEBPACK => ImportMetaPlugin::WEBPACK_VERSION.to_owned(),
      ImportMetaKnownProperties::MAIN => ImportMetaPlugin::import_meta_main(parser),
      ImportMetaKnownProperties::FILENAME | ImportMetaKnownProperties::DIRNAME => {
        get_import_meta_member_replacement(parser, self.property)?
      }
      ImportMetaKnownProperties::RSPACK_RSC => {
        ImportMetaPlugin::process_rspack_rsc(parser, member_expr);
        return Some(true);
      }
      ImportMetaKnownProperties::RESOLVE => return None,
      _ => unreachable!("unexpected import.meta builtin property"),
    };

    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      member_expr.span(parser.ast.ast).into(),
      replacement.into(),
    )));
    Some(true)
  }

  fn skip_undefined_evaluation(&self, parser: &JavascriptParser) -> bool {
    match self.property {
      // dirname/filename may be preserved at runtime based on node options, so don't fold them to undefined.
      ImportMetaKnownProperties::FILENAME | ImportMetaKnownProperties::DIRNAME => true,
      ImportMetaKnownProperties::MAIN | ImportMetaKnownProperties::RSPACK_RSC => {
        self.enabled(parser)
      }
      _ => false,
    }
  }
}

pub struct ImportMetaPlugin;

impl ImportMetaPlugin {
  const WEBPACK_VERSION: &'static str = "5";

  fn known_property(name: &str) -> Option<ImportMetaKnownProperties> {
    ImportMetaBuiltinProperty::from_property(name)
      .map(|builtin| builtin.property)
      .or_else(|| import_meta_runtime_api_from_property(name).map(|api| api.property))
  }

  fn preserve_property(import_meta: &ImportMeta, property: Option<&str>) -> bool {
    match import_meta {
      ImportMeta::PreserveUnknown => true,
      ImportMeta::Granular(_) => property.is_none_or(|property| {
        Self::known_property(property)
          .is_none_or(|property| !import_meta.is_known_property_enabled(property))
      }),
      ImportMeta::Enabled | ImportMeta::Disabled => false,
    }
  }

  fn import_meta_url(parser: &JavascriptParser) -> String {
    Url::from_file_path(parser.resource_data.resource())
      .expect("should be a path")
      .into()
  }

  fn import_meta_main(parser: &mut JavascriptParser) -> String {
    parser.build_info.module_concatenation_bailout =
      Some(ModuleConcatenationBailout::ImportMetaMain);
    parser.add_presentational_dependency(Arc::new(RuntimeRequirementsDependency::add_only(
      RuntimeGlobals::MODULE_CACHE | RuntimeGlobals::ENTRY_MODULE_ID | RuntimeGlobals::MODULE,
    )));
    let module_argument = parser
      .parser_runtime_requirements
      .module_argument(&parser.build_info.module_argument);
    concat_string!(
      "(",
      parser.parser_runtime_requirements.module_cache,
      "[",
      parser.parser_runtime_requirements.entry_module_id,
      "] === ",
      module_argument,
      ")"
    )
  }

  fn import_meta_unknown_property(import_meta: &ImportMeta, members: &[Atom]) -> String {
    if Self::preserve_property(import_meta, members.first().map(Atom::as_ref)) {
      let access = property_access(members.iter().map(Atom::as_ref), 0);
      concat_string!("import.meta", access)
    } else {
      let property = members.iter().join(".");
      let comment = to_normal_comment(&concat_string!("unsupported import.meta.", property));
      let access = property_access(members.iter().map(Atom::as_ref), 1);
      concat_string!(comment, " undefined", access)
    }
  }

  fn process_import_meta_resolve(&self, parser: &mut JavascriptParser, call_expr: CallExpression) {
    let ast = parser.ast.ast;
    let arguments = call_expr.arguments(ast);
    if arguments.len() != 1 {
      return;
    }

    let Some(argument_expr) = ast.first(arguments).and_then(|arg| arg.as_expr(ast)) else {
      return;
    };
    let param = parser.evaluate_expression(argument_expr);
    let callee_span = call_expr.callee(ast).span(ast);
    let range = DependencyRange::from(callee_span);
    let loc = parser.to_dependency_location(range);
    let import_meta_resolve_header_dependency = BoxDependency::new(
      ImportMetaResolveHeaderDependency::new(callee_span.into(), loc),
    );

    if let Some(range) = resolve_call_trailing_comma_range(parser, call_expr) {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(range, ")".into())));
    }

    if param.is_conditional() {
      for option in param.options() {
        if !self.process_import_meta_resolve_item(parser, option) {
          self.process_import_meta_resolve_context(parser, option);
        }
      }
    } else if !self.process_import_meta_resolve_item(parser, &param) {
      self.process_import_meta_resolve_context(parser, &param);
    }
    parser.add_dependency(import_meta_resolve_header_dependency);
  }

  fn process_import_meta_resolve_item(
    &self,
    parser: &mut JavascriptParser,
    param: &eval::BasicEvaluatedExpression,
  ) -> bool {
    if param.is_string() {
      parser.add_dependency(BoxDependency::new(ImportMetaResolveDependency::new(
        param.string().to_owned(),
        param.range().into(),
        parser.in_try,
      )));
      return true;
    }

    false
  }

  fn process_import_meta_resolve_context(
    &self,
    parser: &mut JavascriptParser,
    param: &BasicEvaluatedExpression,
  ) {
    let dep = create_import_meta_resolve_context_dependency(parser, param, param.range().into());
    parser.add_dependency(BoxDependency::new(dep));
  }

  fn process_rspack_rsc(parser: &mut JavascriptParser, member_expr: HookMemberExpression) {
    let importer = get_rspack_rsc_importer(parser);
    mark_import_meta_rsc_used(parser);

    let range = member_expr.span(parser.ast.ast).into();
    let loc = parser.to_dependency_location(range);
    parser.add_dependency(BoxDependency::new(ImportMetaRscDependency::new(
      importer, range, loc,
    )));
  }

  fn process_rspack_rsc_destructuring(parser: &mut JavascriptParser, span: Span) -> String {
    let importer = get_rspack_rsc_importer(parser);
    mark_import_meta_rsc_used(parser);

    let loc = parser.to_dependency_location(span.into());
    parser.add_dependency(BoxDependency::new(
      ImportMetaRscDependency::new_without_replacement(importer, loc),
    ));

    IMPORT_META_RSC_BINDING.to_string()
  }
}

fn get_rspack_rsc_importer(parser: &JavascriptParser) -> String {
  // Keep this aligned with RSC get_module_resource: path + query, no fragment.
  format!(
    "{}{}",
    parser.resource_data.path().map_or("", |path| path.as_str()),
    parser.resource_data.query().unwrap_or("")
  )
}

fn is_lone_surrogate_template_literal(ast: &swc_next_ecma_ast::Ast<'_>, expr: Expr) -> bool {
  let Some(template) = expr.as_template_literal(ast) else {
    return false;
  };
  template.expressions(ast).is_empty()
    && template.quasis(ast).len() == 1
    && ast.first(template.quasis(ast)).is_some_and(|quasi| {
      !quasi.is_cooked_undefined(ast) && ast.get_wtf8(quasi.cooked(ast)).as_str().is_none()
    })
}

fn is_rsc_layer(parser: &JavascriptParser) -> bool {
  parser
    .get_module_layer()
    .is_some_and(|layer| layer == "react-server-components")
}

fn mark_import_meta_rsc_used(parser: &mut JavascriptParser) {
  match parser.build_info.rsc.as_mut() {
    Some(rsc) => {
      rsc.import_meta_rsc = true;
    }
    None => {
      parser.build_info.rsc = Some(Box::new(RscMeta {
        module_type: RscModuleType::Server,
        server_refs: Default::default(),
        client_refs: Default::default(),
        import_meta_rsc: true,
        is_cjs: false,
        action_ids: Default::default(),
      }));
    }
  }
}

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ImportMetaPlugin {
  fn evaluate_typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    let import_meta = parser.javascript_options.import_meta();
    let ast = parser.ast.ast;
    let mut evaluated = None;
    if for_name == expr_name::IMPORT_META {
      evaluated = Some("object".to_string());
    } else if let Some(property) = ImportMetaBuiltinProperty::from_name(for_name)
      && let Some(type_of) = property.evaluate_typeof(parser)
    {
      evaluated = Some(type_of.to_string())
    } else if let Some(api) = import_meta_runtime_api_from_name(for_name)
      && import_meta.is_known_property_enabled(api.property)
    {
      evaluated = Some(api.type_of.to_string())
    } else if let Some(member_expr) = expr.argument(ast).as_member_expression(ast)
      && let Some(meta_expr) = member_expr.object(ast).as_meta_property(ast)
      && meta_expr
        .get_root_name(ast)
        .is_some_and(|name| name == expr_name::IMPORT_META)
      && match classify_property_key(ast, member_expr.property(ast)) {
        PropertyKeyValue::IdentifierName(identifier) => {
          !Self::preserve_property(import_meta, Some(ast.get_utf8(identifier.name(ast))))
        }
        PropertyKeyValue::StringLiteral(string) if member_expr.computed(ast) => {
          !Self::preserve_property(import_meta, ast.get_wtf8(string.value(ast)).as_str())
        }
        PropertyKeyValue::OtherExpr(expr) if member_expr.computed(ast) => {
          if let Some(property) = member_property_key_to_atom(ast, member_expr.property(ast)) {
            !Self::preserve_property(import_meta, Some(property.as_ref()))
          } else if is_lone_surrogate_template_literal(ast, expr) {
            !Self::preserve_property(import_meta, None)
          } else {
            false
          }
        }
        _ if member_expr.computed(ast) => {
          member_property_key_to_atom(ast, member_expr.property(ast))
            .is_some_and(|property| !Self::preserve_property(import_meta, Some(property.as_ref())))
        }
        _ => false,
      }
    {
      evaluated = Some("undefined".to_string())
    }
    let span = expr.span(ast);
    evaluated.map(|e| eval::evaluate_to_string(e, span.real_lo(), span.real_hi()))
  }

  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&crate::visitors::ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    let property = ImportMetaBuiltinProperty::from_name(for_name)?;
    property.evaluate_identifier(parser, start, end)
  }

  fn evaluate(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: Expr,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    let import_meta = parser.javascript_options.import_meta();
    let ast = parser.ast.ast;
    if let Some(member) = expr.as_member_expression(ast)
      && let Some(meta_prop) = member.object(ast).as_meta_property(ast)
      && meta_prop
        .get_root_name(ast)
        .is_some_and(|name| name == expr_name::IMPORT_META)
    {
      if let PropertyKeyData::IdentifierName(identifier) =
        ast.property_key_data(member.property(ast))
      {
        let property_name = ast.get_utf8(identifier.name(ast));
        // - Skip `dirname` and `filename` - they are handled by `member`
        //   and may have runtime values when node.__dirname/node.__filename is false
        // - Skip `main` - it will generate dynamic code: `moduleCache[entryModuleId] === module`
        if ImportMetaBuiltinProperty::from_property(property_name)
          .is_some_and(|property| property.skip_undefined_evaluation(parser))
          || import_meta_runtime_api_from_property(property_name)
            .is_some_and(|api| import_meta.is_known_property_enabled(api.property))
          || Self::preserve_property(import_meta, Some(property_name))
        {
          return None;
        }
        let span = member.span(ast);
        return Some(eval::evaluate_to_undefined(span.real_lo(), span.real_hi()));
      }
      if member.computed(ast) {
        if let Some(property) = member_property_key_to_atom(ast, member.property(ast)) {
          // Check for computed properties like import.meta["dirname"] and import.meta[`dirname`]
          if ImportMetaBuiltinProperty::from_property(property.as_ref())
            .is_some_and(|property| property.skip_undefined_evaluation(parser))
            || import_meta_runtime_api_from_property(property.as_ref())
              .is_some_and(|api| import_meta.is_known_property_enabled(api.property))
            || Self::preserve_property(import_meta, Some(property.as_ref()))
          {
            return None;
          }
          let span = member.span(ast);
          return Some(eval::evaluate_to_undefined(span.real_lo(), span.real_hi()));
        }
        let is_lone_surrogate = match classify_property_key(ast, member.property(ast)) {
          PropertyKeyValue::StringLiteral(string) => {
            ast.get_wtf8(string.value(ast)).as_str().is_none()
          }
          PropertyKeyValue::OtherExpr(expr) => is_lone_surrogate_template_literal(ast, expr),
          _ => false,
        };
        if is_lone_surrogate && !Self::preserve_property(import_meta, None) {
          let span = member.span(ast);
          return Some(eval::evaluate_to_undefined(span.real_lo(), span.real_hi()));
        }
      }
    }
    None
  }

  fn r#typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    unary_expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    match for_name {
      expr_name::IMPORT_META => {
        parser.add_presentational_dependency(Arc::new(ConstDependency::new(
          unary_expr.span(parser.ast.ast).into(),
          "'object'".into(),
        )));
        Some(true)
      }
      _ => {
        if let Some(property) = ImportMetaBuiltinProperty::from_name(for_name) {
          return property.add_typeof_dependency(parser, unary_expr);
        }
        let api = import_meta_runtime_api_from_name(for_name)?;
        if !import_meta.is_known_property_enabled(api.property) {
          return None;
        }
        parser.add_presentational_dependency(Arc::new(ConstDependency::new(
          unary_expr.span(parser.ast.ast).into(),
          format!("'{}'", api.type_of).into(),
        )));
        Some(true)
      }
    }
  }

  fn can_collect_destructuring_assignment_properties(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: Expr,
  ) -> Option<bool> {
    if expr.is_meta_property(parser.ast.ast) {
      return Some(true);
    }
    None
  }

  fn meta_property(
    &self,
    parser: &mut JavascriptParser<'p>,
    root_name: &str,
    span: Span,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    if root_name == expr_name::IMPORT_META {
      let destructuring_assignment_properties = parser
        .destructuring_assignment_properties
        .get(&span)
        .cloned();
      let lone_surrogates = parser
        .destructuring_assignment_properties
        .get_lone_surrogates(&span)
        .cloned();

      if let Some(referenced_properties_in_destructuring) = destructuring_assignment_properties {
        let mut content = String::from("({");
        let mut has_property = false;
        for prop in referenced_properties_in_destructuring.iter() {
          if has_property {
            content.push(',');
          }
          has_property = true;
          let rendered = parser
            .plugin_drive()
            .import_meta_property_in_destructuring(parser, prop)
            .or_else(|| {
              if let Some(property) = ImportMetaBuiltinProperty::from_property(prop.id.as_ref()) {
                property.render_destructuring(parser, span)
              } else if let Some(api) = import_meta_runtime_api_from_property(prop.id.as_ref())
                && import_meta.is_known_property_enabled(api.property)
              {
                render_import_meta_runtime_api_destructuring(parser, api)
              } else {
                None
              }
            });
          if let Some(property) = rendered {
            content.push_str(&property);
          } else {
            content.push('[');
            content.push_str(&rspack_util::json_stringify_str(&prop.id));
            content.push_str("]: ");
            content.push_str(&Self::import_meta_unknown_property(
              import_meta,
              std::slice::from_ref(&prop.id),
            ));
          }
        }
        if let Some(lone_surrogates) = lone_surrogates
          && Self::preserve_property(import_meta, None)
        {
          for key in &lone_surrogates {
            if has_property {
              content.push(',');
            }
            has_property = true;
            content.push('[');
            content.push_str(key);
            content.push_str("]: import.meta[");
            content.push_str(key);
            content.push(']');
          }
        }
        content.push_str("})");
        parser.add_presentational_dependency(Arc::new(ConstDependency::new(
          span.into(),
          content.into(),
        )));
        Some(true)
      } else {
        // import.meta
        // warn when access import.meta directly
        let mut error: Error = create_traceable_error(
          "Critical dependency".into(),
          "Accessing import.meta directly is unsupported (only property access or destructuring is supported)".into(),
          parser.source.to_string(),
          span.into()
        );
        error.severity = Severity::Warning;
        parser.add_warning(error.into());

        let content = if parser.is_asi_position(span.start) {
          ";({})"
        } else {
          "({})"
        };
        parser.add_presentational_dependency(Arc::new(ConstDependency::new(
          span.into(),
          content.into(),
        )));
        Some(true)
      }
    } else {
      None
    }
  }

  fn member(
    &self,
    parser: &mut JavascriptParser<'p>,
    member_expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    if let Some(property) = ImportMetaBuiltinProperty::from_name(for_name)
      && let Some(handled) = property.member(parser, member_expr)
    {
      Some(handled)
    } else if let Some(api) = import_meta_runtime_api_from_name(for_name)
      && import_meta.is_known_property_enabled(api.property)
    {
      import_meta_runtime_api_member(parser, member_expr.span(parser.ast.ast), api)
    } else {
      None
    }
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    if parser.javascript_options.import_meta_resolve == Some(true)
      && for_name == expr_name::IMPORT_META_RESOLVE
      && import_meta.is_known_property_enabled(ImportMetaKnownProperties::RESOLVE)
    {
      self.process_import_meta_resolve(parser, call_expr);
      return Some(true);
    }
    if let Some(api) = import_meta_runtime_api_from_name(for_name) {
      if !import_meta.is_known_property_enabled(api.property) {
        return None;
      }
      return import_meta_runtime_api_call(parser, call_expr, api);
    }
    None
  }

  fn assign_member_chain(
    &self,
    parser: &mut JavascriptParser,
    expr: AssignmentExpression,
    members: &[Atom],
    member_ranges: &[Span],
    for_name: &str,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    if for_name != expr_name::IMPORT_META {
      return None;
    }
    let property = members.first()?;
    let api = import_meta_runtime_api_from_property(property.as_ref())?;
    if !import_meta.is_known_property_enabled(api.property) {
      return None;
    }
    let full_assignment = members.len() == 1;
    let ast = parser.ast.ast;
    let span = if full_assignment {
      expr.left(ast).span(ast)
    } else {
      member_ranges
        .get(1)
        .copied()
        .unwrap_or_else(|| expr.left(ast).span(ast))
    };
    let handled = import_meta_runtime_api_assign(
      parser,
      span,
      expr.right(ast).span(ast),
      expr.span(ast),
      api,
      full_assignment,
      expr.operator(ast),
    );
    if handled.is_some() {
      parser.walk_expression(expr.right(ast));
    }
    handled
  }

  fn optional_chaining(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ChainExpression,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    let ast = parser.ast.ast;
    let call_expr = expr.expression(ast).as_call_expression(ast)?;
    let info = parser.get_member_expression_info_from_expr(
      call_expr.callee(ast),
      AllowedMemberTypes::Expression,
    )?;
    let MemberExpressionInfo::Expression(info) = info else {
      return None;
    };
    let ExportedVariableInfo::Name(root) = &info.root_info else {
      return None;
    };
    if root != expr_name::IMPORT_META {
      return None;
    }

    let first_property = info.members.first()?;
    if Self::preserve_property(import_meta, Some(first_property.as_str())) {
      return None;
    }

    let optional_after_first_property = info
      .members_optionals
      .get(1)
      .is_some_and(|optional| *optional);
    if !optional_after_first_property {
      return None;
    }

    let first_property_expr = get_non_optional_member_chain_from_expr(
      ast,
      call_expr.callee(ast),
      (info.members.len() - 1) as i32,
    );
    if !parser
      .evaluate_expression(first_property_expr)
      .is_undefined()
    {
      return None;
    }

    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      expr.span(ast).into(),
      "undefined".into(),
    )));
    Some(true)
  }

  fn unhandled_expression_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    root_info: &ExportedVariableInfo,
    expr: HookMemberExpression,
  ) -> Option<bool> {
    let import_meta = parser.javascript_options.import_meta();
    let expr = expr.ecma()?;
    match root_info {
      ExportedVariableInfo::Name(root) => {
        if root == expr_name::IMPORT_META {
          if matches!(import_meta, ImportMeta::PreserveUnknown) {
            return Some(true);
          }
          let members = parser
            .get_member_expression_info(
              Expr::MemberExpression(expr),
              AllowedMemberTypes::Expression,
            )
            .and_then(|info| match info {
              MemberExpressionInfo::Expression(res) => Some(res),
              _ => None,
            });

          let Some(members) = members else {
            if Self::preserve_property(import_meta, None) {
              return Some(true);
            }
            parser.add_presentational_dependency(Arc::new(ConstDependency::new(
              expr.object(parser.ast.ast).span(parser.ast.ast).into(),
              "({})".into(),
            )));
            return Some(true);
          };
          if Self::preserve_property(import_meta, members.members.first().map(Atom::as_ref)) {
            return Some(true);
          }
          let unknown_members = members.members.as_slice();
          let dep = if members.members.get(1).is_some()
            && members
              .members_optionals
              .get(1)
              .is_some_and(|optional| *optional)
          {
            ConstDependency::new(expr.span(parser.ast.ast).into(), "undefined".into())
          } else {
            ConstDependency::new(
              expr.span(parser.ast.ast).into(),
              Self::import_meta_unknown_property(import_meta, unknown_members).into(),
            )
          };

          parser.add_presentational_dependency(Arc::new(dep));
          return Some(true);
        }
      }
      ExportedVariableInfo::VariableInfo(_) => (),
    }
    None
  }
}

// use when parser.import_meta is false
pub struct ImportMetaDisabledPlugin;

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ImportMetaDisabledPlugin {
  fn meta_property(
    &self,
    parser: &mut JavascriptParser<'p>,
    root_name: &str,
    span: Span,
  ) -> Option<bool> {
    let import_meta_name = parser.compiler_options.output.import_meta_name.clone();
    if import_meta_name == expr_name::IMPORT_META {
      None
    } else if root_name == expr_name::IMPORT_META {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        span.into(),
        import_meta_name.into(),
      )));
      Some(true)
    } else {
      None
    }
  }
}
