use concat_string::concat_string;
use rspack_core::{
  BoxDependency, Context, ContextGlobOptions, ContextMode, ContextModulePattern,
  ContextNameSpaceObject, ContextOptions, DependencyCategory, ReferencedSpecifier,
  compile_context_module_glob_request, get_context, normalize_path_separators,
  normalize_path_separators_for_path,
};
use rspack_error::{Error, Result, Severity};
use rspack_macros::AstObject;
use rspack_paths::Utf8Path;
use rspack_regex::RspackRegex;
use rspack_util::{
  SpanExt, identifier::relative_path_to_request, node_path::NodePath, swc::AstSubRangeExt,
};
use sugar_path::SugarPath;
use swc_next_ecma_ast::{Ast, CallExpression, Expr, GetSpan, ObjectExpression};

use super::JavascriptParserPlugin;
use crate::{
  Atom,
  dependency::ImportMetaContextDependency,
  utils::{
    eval::{self, BasicEvaluatedExpression},
    object_properties::{FromAstExpr, get_from_object},
  },
  visitors::{
    JavascriptParser, clean_regexp_in_context_module, create_traceable_error,
    default_context_reg_exp, expr_name, static_string_from_expr,
  },
};

/// Options of `import.meta.webpackContext(request, options)`, mirroring the
/// TypeScript declaration in `packages/rspack/module.d.ts`.
#[derive(Debug, Default, AstObject)]
#[ast_object(rename_all = "camelCase")]
struct ImportMetaWebpackContextOptions {
  reg_exp: Option<RspackRegex>,
  include: Option<RspackRegex>,
  exclude: Option<RspackRegex>,
  mode: Option<ContextMode>,
  /// Absent or unrecognized means `true`.
  recursive: Option<bool>,
}

/// Options of `import.meta.glob(pattern, options)`, mirroring
/// `Rspack.ImportMetaGlobOptions` in `packages/rspack/module.d.ts`.
#[derive(Debug, Default, AstObject)]
#[ast_object(rename_all = "camelCase")]
struct ImportMetaGlobOptions {
  eager: bool,
  import: Option<String>,
  query: Option<ImportMetaGlobQuery>,
  base: Option<String>,
  exhaustive: bool,
}

impl From<&ImportMetaWebpackContextOptions> for ContextOptions {
  fn from(options: &ImportMetaWebpackContextOptions) -> Self {
    Self {
      pattern: options.reg_exp.clone().into(),
      include: options.include.clone(),
      exclude: options.exclude.clone(),
      mode: options.mode.clone().unwrap_or(ContextMode::Sync),
      recursive: options.recursive.unwrap_or(true),
      ..Default::default()
    }
  }
}

impl ImportMetaGlobOptions {
  fn to_context_options(
    &self,
    context: Context,
    compiler_context: Context,
    case_sensitive: bool,
  ) -> ContextOptions {
    ContextOptions {
      mode: if self.eager {
        ContextMode::Sync
      } else {
        ContextMode::Lazy
      },
      glob: Some(Box::new(ContextGlobOptions {
        context,
        compiler_context,
        import: self.import.clone(),
        exhaustive: self.exhaustive,
        case_sensitive,
      })),
      ..Default::default()
    }
  }
}

#[derive(Debug)]
enum ImportMetaGlobQuery {
  String(String),
  Record(Vec<(String, ImportMetaGlobQueryValue)>),
}

impl FromAstExpr for ImportMetaGlobQuery {
  fn from_ast_expr(ast: &Ast<'_>, expr: Expr) -> Result<Option<Self>> {
    if let Some(query) = String::from_ast_expr(ast, expr)? {
      return Ok(Some(Self::String(query)));
    }
    Ok(Vec::<(String, ImportMetaGlobQueryValue)>::from_ast_expr(ast, expr)?.map(Self::Record))
  }
}

#[derive(Debug)]
enum ImportMetaGlobQueryValue {
  String(String),
  Number(f64),
  Bool(bool),
}

impl FromAstExpr for ImportMetaGlobQueryValue {
  fn from_ast_expr(ast: &Ast<'_>, expr: Expr) -> Result<Option<Self>> {
    if let Some(value) = String::from_ast_expr(ast, expr)? {
      return Ok(Some(Self::String(value)));
    }
    if let Some(value) = f64::from_ast_expr(ast, expr)? {
      return Ok(Some(Self::Number(value)));
    }
    Ok(bool::from_ast_expr(ast, expr)?.map(Self::Bool))
  }
}

fn add_ast_object_warning(parser: &mut JavascriptParser, mut error: Error) {
  error.severity = Severity::Warning;
  error.src = Some(parser.source.to_string().into());
  error.hide_stack = Some(true);
  parser.add_warning(error.into());
}

impl ImportMetaGlobQuery {
  fn to_query_string(&self) -> String {
    match self {
      Self::String(query) => normalize_import_meta_glob_query(query.clone()),
      Self::Record(entries) => {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        for (key, value) in entries {
          let value = match value {
            ImportMetaGlobQueryValue::String(value) => value.clone(),
            ImportMetaGlobQueryValue::Number(value) => value.to_string(),
            ImportMetaGlobQueryValue::Bool(value) => value.to_string(),
          };
          serializer.append_pair(key, &value);
        }
        normalize_import_meta_glob_query(serializer.finish())
      }
    }
  }
}

fn parse_import_meta_glob_case_sensitive(
  glob_options: Option<ObjectExpression>,
  parser: &mut JavascriptParser,
) -> bool {
  let ast = parser.ast.ast;
  let Some(value) =
    glob_options.and_then(|object| get_from_object(ast, object, &["caseSensitive"]))
  else {
    return true;
  };

  let evaluated = parser.evaluate_expression(value);
  if evaluated.is_bool() {
    return evaluated.bool();
  }

  let mut error: Error = create_traceable_error(
    "Invalid import.meta.glob option".into(),
    "import.meta.glob() 'caseSensitive' option must be a constant boolean (true or false), defaulting to true".into(),
    parser.source.to_string(),
    value.span(ast).into(),
  );
  error.severity = Severity::Warning;
  error.hide_stack = Some(true);
  parser.add_warning(error.into());
  true
}

fn static_glob_patterns_from_expr(ast: &Ast<'_>, expr: Expr) -> Option<Vec<String>> {
  if let Some(pattern) = static_string_from_expr(ast, expr) {
    return Some(vec![pattern]);
  }

  let array = expr.as_array_expression(ast)?;
  ast
    .optional_nodes(array.elements(ast))
    .map(|element| {
      let element = element?;
      static_string_from_expr(ast, element.as_expr(ast)?)
    })
    .collect()
}

fn normalize_import_meta_glob_query(query: String) -> String {
  if query.is_empty() || query.starts_with('?') {
    query
  } else {
    concat_string!("?", query)
  }
}

fn import_meta_glob_path_parts<'a>(
  context: &'a str,
  compiler_context: &'a str,
  path: &'a str,
) -> (&'a str, &'a str) {
  if let Some(path) = path.strip_prefix('/') {
    (compiler_context, path)
  } else {
    (context, path)
  }
}

fn join_import_meta_glob_path(base: &str, path: &str) -> String {
  normalize_path_separators(
    Utf8Path::new(base)
      .node_join_posix(path)
      .node_normalize_posix()
      .as_ref(),
  )
}

fn join_import_meta_glob_fs_path(base: &str, path: &str) -> String {
  let base = normalize_path_separators_for_path(base);
  normalize_path_separators_for_path(
    Utf8Path::new(&base)
      .node_join_posix(path)
      .node_normalize_posix()
      .as_ref(),
  )
}

fn resolve_import_meta_glob_context(
  context: &str,
  compiler_context: &str,
  base: Option<&str>,
) -> String {
  let Some(base) = base else {
    return context.to_string();
  };

  let base = normalize_path_separators_for_path(base);
  let (base_context, path_to_join) =
    import_meta_glob_path_parts(context, compiler_context, base.as_str());
  join_import_meta_glob_fs_path(base_context, path_to_join)
}

fn absolute_path_to_glob_request(context: &str, absolute_path: &str) -> String {
  let relative_path = absolute_path.as_path().relative(context);
  let relative_path = relative_path.to_string_lossy();
  let relative_path = normalize_path_separators_for_path(&relative_path);
  relative_path_to_request(&relative_path).into_owned()
}

fn normalize_base_glob_pattern(
  pattern: String,
  base_context: &str,
  compiler_context: &str,
) -> String {
  let (negative, pattern) = if let Some(pattern) = pattern.strip_prefix('!') {
    (true, pattern)
  } else {
    (false, pattern.as_str())
  };

  let pattern = normalize_path_separators(pattern);
  let Some(pattern) = pattern.strip_prefix('/') else {
    return if negative {
      concat_string!("!", pattern)
    } else {
      pattern
    };
  };

  let compiler_context = normalize_path_separators_for_path(compiler_context);
  let absolute_pattern = join_import_meta_glob_path(&compiler_context, pattern);
  let relative_pattern = absolute_path_to_glob_request(base_context, &absolute_pattern);

  if negative {
    concat_string!("!", relative_pattern)
  } else {
    relative_pattern
  }
}

fn normalize_import_meta_glob_patterns(
  patterns: Vec<String>,
  base_context: &str,
  compiler_context: &str,
  has_custom_base: bool,
) -> Vec<String> {
  if has_custom_base {
    patterns
      .into_iter()
      .map(|pattern| normalize_base_glob_pattern(pattern, base_context, compiler_context))
      .collect()
  } else {
    patterns
  }
}

fn create_import_meta_context_dependency(
  node: CallExpression,
  parser: &mut JavascriptParser,
) -> Option<ImportMetaContextDependency> {
  let ast = parser.ast.ast;
  let dyn_imported = ast.first(node.arguments(ast))?.as_expr(ast)?;
  // TODO: should've used expression evaluation to handle cases like `abc${"efg"}`, etc.
  let request = static_string_from_expr(ast, dyn_imported)?;
  let raw_options = ast
    .second(node.arguments(ast))
    .and_then(|arg| arg.as_expr(ast))
    .and_then(|expr| expr.as_object_expression(ast));
  let options = match raw_options {
    Some(raw_options) => {
      let (options, diagnostics) =
        ImportMetaWebpackContextOptions::from_ast_object_with_diagnostics(ast, raw_options);
      for diagnostic in diagnostics {
        add_ast_object_warning(parser, diagnostic);
      }
      options
    }
    None => ImportMetaWebpackContextOptions::default(),
  };
  let regexp_span = options.reg_exp.as_ref().and_then(|_| {
    raw_options
      .and_then(|options| get_from_object(ast, options, &["regExp"]))
      .map(|regexp| regexp.span(ast).into())
  });
  let regexp = options
    .reg_exp
    .clone()
    .unwrap_or_else(default_context_reg_exp);
  let span = node.span(ast);
  let context_options = ContextOptions {
    pattern: clean_regexp_in_context_module(regexp, regexp_span, parser).into(),
    category: DependencyCategory::Esm,
    request,
    start: span.real_lo(),
    end: span.real_hi(),
    ..ContextOptions::from(&options)
  };
  Some(ImportMetaContextDependency::new(
    context_options,
    span.into(),
    parser.in_try,
  ))
}

fn create_import_meta_glob_dependency(
  node: CallExpression,
  parser: &mut JavascriptParser,
) -> Option<ImportMetaContextDependency> {
  let ast = parser.ast.ast;
  let dyn_imported = ast.first(node.arguments(ast))?.as_expr(ast)?;
  let raw_glob_patterns = static_glob_patterns_from_expr(ast, dyn_imported)?;
  let importer_context = get_context(parser.resource_data);
  let glob_options = ast
    .second(node.arguments(ast))
    .and_then(|arg| arg.as_expr(ast))
    .and_then(|expr| expr.as_object_expression(ast));
  let options = match glob_options {
    Some(raw_options) => {
      let (options, diagnostics) =
        ImportMetaGlobOptions::from_ast_object_with_diagnostics(ast, raw_options);
      for diagnostic in diagnostics {
        add_ast_object_warning(parser, diagnostic);
      }
      options
    }
    None => ImportMetaGlobOptions::default(),
  };
  let glob_query = options
    .query
    .as_ref()
    .map_or_else(String::new, ImportMetaGlobQuery::to_query_string);
  let base = options.base.as_deref();
  let glob_case_sensitive = parse_import_meta_glob_case_sensitive(glob_options, parser);
  let context = resolve_import_meta_glob_context(
    importer_context.as_str(),
    parser.compiler_options.context.as_str(),
    base,
  );
  let glob_patterns = normalize_import_meta_glob_patterns(
    raw_glob_patterns,
    context.as_str(),
    parser.compiler_options.context.as_str(),
    base.is_some(),
  );
  let compiled = compile_context_module_glob_request(
    &concat_string!(".", glob_query),
    &glob_patterns,
    context.as_str(),
    parser.compiler_options.context.as_str(),
    true,
    glob_case_sensitive,
  );

  let referenced_specifiers = options
    .import
    .as_deref()
    .filter(|import| *import != "*")
    .map(|import| vec![ReferencedSpecifier::new(vec![Atom::from(import)])]);
  let namespace_object = if parser.build_meta.strict_esm_module() {
    ContextNameSpaceObject::Strict
  } else {
    ContextNameSpaceObject::Bool(true)
  };

  let span = node.span(ast);
  let context_options = ContextOptions {
    pattern: ContextModulePattern::Glob(glob_patterns),
    recursive: compiled.recursive,
    category: DependencyCategory::Esm,
    request: compiled.request,
    namespace_object,
    start: span.real_lo(),
    end: span.real_hi(),
    referenced_specifiers,
    ..options.to_context_options(
      context.into(),
      parser.compiler_options.context.clone(),
      glob_case_sensitive,
    )
  };
  Some(ImportMetaContextDependency::new_glob(
    context_options,
    span.into(),
    parser.in_try,
  ))
}

pub struct ImportMetaContextDependencyParserPlugin {
  pub webpack_context: bool,
  pub glob: bool,
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ImportMetaContextDependencyParserPlugin {
  fn evaluate_identifier(
    &self,
    _parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&crate::visitors::ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    let name = match for_name {
      expr_name::IMPORT_META_CONTEXT if self.webpack_context => expr_name::IMPORT_META_CONTEXT,
      expr_name::IMPORT_META_GLOB if self.glob => expr_name::IMPORT_META_GLOB,
      _ => return None,
    };

    Some(eval::evaluate_to_identifier(
      name.into(),
      expr_name::IMPORT_META.into(),
      Some(true),
      start,
      end,
    ))
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    let arguments = expr.arguments(parser.ast.ast);
    if arguments.is_empty() || arguments.len() > 2 {
      return None;
    }

    let dep = match for_name {
      expr_name::IMPORT_META_CONTEXT if self.webpack_context => {
        create_import_meta_context_dependency(expr, parser)
      }
      expr_name::IMPORT_META_GLOB if self.glob => create_import_meta_glob_dependency(expr, parser),
      _ => None,
    };

    if let Some(dep) = dep {
      parser.add_dependency(BoxDependency::new(dep));
      Some(true)
    } else {
      None
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn converts_webpack_context_options() {
    let options = ImportMetaWebpackContextOptions {
      reg_exp: Some(RspackRegex::with_flags("^\\./", "i").expect("valid regexp")),
      include: Some(RspackRegex::new("include").expect("valid regexp")),
      exclude: Some(RspackRegex::new("exclude").expect("valid regexp")),
      mode: Some(ContextMode::Lazy),
      recursive: Some(false),
    };
    let context_options = ContextOptions::from(&options);

    assert_eq!(context_options.mode, ContextMode::Lazy);
    assert!(!context_options.recursive);
    assert_eq!(context_options.pattern.reg_exp(), options.reg_exp.as_ref());
    assert_eq!(context_options.include, options.include);
    assert_eq!(context_options.exclude, options.exclude);
  }

  #[test]
  fn converts_glob_options() {
    let options = ImportMetaGlobOptions {
      eager: false,
      import: Some("default".to_string()),
      exhaustive: true,
      ..Default::default()
    };
    let context_options =
      options.to_context_options("/project/src".into(), "/project".into(), false);
    let glob = context_options.glob.expect("glob options");

    assert_eq!(context_options.mode, ContextMode::Lazy);
    assert_eq!(glob.import.as_deref(), Some("default"));
    assert!(glob.exhaustive);
    assert!(!glob.case_sensitive);
    assert_eq!(glob.context.as_str(), "/project/src");
    assert_eq!(glob.compiler_context.as_str(), "/project");
  }
}
