use std::sync::{Arc, LazyLock};

use itertools::Itertools;
use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, ConstDependency, DependencyRange, EntryOptions,
  GroupOptions, JavascriptParserWorkerOptions, JavascriptParserWorkerUrl,
};
use rspack_error::Severity;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_macros::AstObject;
use rspack_util::{
  SpanExt,
  identifier::{push_absolute_to_request, split_resource},
  swc::AstSubRangeExt,
};
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::{
  Argument, ArgumentData, CallExpression, GetSpan, NewExpression, Span, SubRange,
  VariableDeclaration, VariableDeclarator,
};
use url::Url;

use super::{
  JavascriptParserPlugin,
  esm_import_dependency_parser_plugin::{ESM_SPECIFIER_TAG, ESMSpecifierData},
  url_plugin::get_url_request,
};
use crate::{
  Atom,
  dependency::{CreateScriptUrlDependency, WorkerDependency},
  magic_comment::try_extract_magic_comment,
  parser_plugin::url_plugin::is_meta_url,
  visitors::{JavascriptParser, PatternIdentifier, TagInfoData},
};

#[derive(Debug)]
struct ParsedNewWorkerPath {
  pub range: (u32, u32),
  pub range_request: Option<(u32, u32)>,
  pub value: String,
}

/// Options of `new Worker(url, options)`.
#[derive(Debug, Default, AstObject)]
struct NewWorkerOptions {
  name: Option<String>,
}

#[derive(Debug)]
struct ParsedNewWorkerOptions {
  pub range: Option<(u32, u32)>,
  pub name: Option<String>,
  pub kind: ParsedNewWorkerOptionsKind,
}

#[derive(Debug, Clone, Copy)]
enum ParsedNewWorkerOptionsKind {
  Object,
  SharedWorkerString,
  SharedWorkerUnknown,
}

#[derive(Debug)]
struct ParsedNewWorkerImportOptions {
  pub name: Option<String>,
  pub ignored: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
struct WorkerDependencySettings {
  is_worklet: bool,
  is_node_worker: bool,
  url_mode: Option<JavascriptParserWorkerUrl>,
}

fn parse_new_worker_options(
  parser: &mut JavascriptParser,
  arg: Argument,
  is_shared_worker: bool,
) -> ParsedNewWorkerOptions {
  let ast = parser.ast.ast;
  let expression = arg.as_expr(ast);
  let obj = expression.and_then(|expression| expression.as_object_expression(ast));
  let string = expression.and_then(|expression| expression.as_string_literal(ast));
  let name = if let Some(obj) = obj {
    let (options, diagnostics) = NewWorkerOptions::from_ast_object_with_diagnostics(ast, obj);
    for mut diagnostic in diagnostics {
      diagnostic.severity = Severity::Warning;
      diagnostic.src = Some(parser.source.to_string().into());
      diagnostic.hide_stack = Some(true);
      parser.add_warning(diagnostic.into());
    }
    options.name
  } else if is_shared_worker {
    string.map(|string| {
      ast
        .get_wtf8(string.value(ast))
        .to_string_lossy()
        .into_owned()
    })
  } else {
    None
  };
  let kind = if obj.is_some() || !is_shared_worker {
    ParsedNewWorkerOptionsKind::Object
  } else if string.is_some() {
    ParsedNewWorkerOptionsKind::SharedWorkerString
  } else {
    ParsedNewWorkerOptionsKind::SharedWorkerUnknown
  };
  let span = arg.span(ast);
  ParsedNewWorkerOptions {
    range: Some((span.real_lo(), span.real_hi())),
    name,
    kind,
  }
}

fn parse_new_worker_options_from_comments(
  parser: &mut JavascriptParser,
  span: Span,
  diagnostic_span: Span,
) -> Option<ParsedNewWorkerImportOptions> {
  let comments = try_extract_magic_comment(parser, diagnostic_span, span);
  if comments.get_ignore().is_some() || comments.get_chunk_name().is_some() {
    Some(ParsedNewWorkerImportOptions {
      name: comments.get_chunk_name().cloned(),
      ignored: comments.get_ignore(),
    })
  } else {
    None
  }
}

/// Makes the file path of each identifier segment relative to the context.
/// A query or a fragment is not a path, so it is kept as written.
fn make_file_paths_relative(context: &str, identifier: &str) -> String {
  let mut result = String::with_capacity(identifier.len());
  for segment in identifier.split_inclusive(['|', '!']) {
    let (segment, delimiter) = match segment.strip_suffix(['|', '!']) {
      Some(rest) => (rest, &segment[rest.len()..]),
      None => (segment, ""),
    };
    let (path, query, fragment) = split_resource(segment);
    push_absolute_to_request(context, path, &mut result);
    result.push_str(query.unwrap_or_default());
    result.push_str(fragment.unwrap_or_default());
    result.push_str(delimiter);
  }
  result
}

/// Writes a field with its byte length first, so two fields that sit side by
/// side cannot be read as one.
fn hash_field(hasher: &mut RspackHasher, bytes: &[u8]) {
  hasher.write(&(bytes.len() as u64).to_le_bytes());
  hasher.write(bytes);
}

fn add_dependencies(
  parser: &mut JavascriptParser,
  span: Span,
  first_arg: Argument,
  parsed_path: ParsedNewWorkerPath,
  parsed_options: Option<ParsedNewWorkerOptions>,
  need_new_url: bool,
  settings: WorkerDependencySettings,
) {
  let ast = parser.ast.ast;
  let output_options = &parser.compiler_options.output;
  let mut hasher = RspackHasher::from(output_options);
  // Relative to the context, so the runtime does not follow the project folder.
  // The layer is a name, not a path, so it is hashed as written.
  let layer = parser.module_layer;
  let identifier = parser.module_identifier.as_str();
  let identifier = layer
    .and_then(|layer| identifier.strip_suffix(layer.as_str())?.strip_suffix('|'))
    .unwrap_or(identifier);
  let identifier = make_file_paths_relative(parser.compiler_options.context.as_str(), identifier);
  hash_field(&mut hasher, identifier.as_bytes());
  hasher.write(&[u8::from(layer.is_some())]);
  hash_field(&mut hasher, layer.map_or(&[], |layer| layer.as_bytes()));
  parser.worker_index.hash(&mut hasher);
  parser.worker_index += 1;
  let digest = hasher.digest(&output_options.hash_digest);
  let runtime = digest
    .rendered(output_options.hash_digest_length)
    .to_owned();
  let options_range = parsed_options.as_ref().and_then(|options| options.range);
  let options_kind = parsed_options.as_ref().map(|options| options.kind);
  let name = parsed_options.and_then(|options| options.name);
  let output_module = output_options.module;
  let dep = BoxDependency::new(WorkerDependency::new(
    parsed_path.value,
    output_options.worker_public_path.clone(),
    span.into(),
    parsed_path.range.into(),
    parsed_path.range_request.map(Into::into),
    need_new_url,
    settings.url_mode,
  ));
  let range = DependencyRange::from(span);
  let loc = parser.to_dependency_location(range);
  let mut block =
    AsyncDependenciesBlock::new(*parser.module_identifier, loc, None, vec![dep], None);
  block.set_group_options(GroupOptions::Entrypoint(Box::new(EntryOptions {
    name,
    runtime: Some(runtime.into()),
    // Node CommonJS workers and module workers keep module `this`, unlike classic browser scripts.
    worker: Some(!settings.is_node_worker && !output_module),
    worklet: Some(settings.is_worklet),
    chunk_loading: Some(output_options.worker_chunk_loading.clone()),
    wasm_loading: Some(output_options.worker_wasm_loading.clone()),
    async_chunks: None,
    public_path: None,
    base_uri: None,
    filename: None,
    library: None,
    depend_on: None,
    layer: None,
  })));

  parser.add_block(Box::new(block));

  if parser.compiler_options.output.trusted_types.is_some() {
    parser.add_dependency(BoxDependency::new(CreateScriptUrlDependency::new(
      span.into(),
      first_arg.span(ast).into(),
    )));
  }

  if let Some(options_range) = options_range {
    if matches!(
      options_kind,
      Some(ParsedNewWorkerOptionsKind::SharedWorkerString)
    ) && !output_module
    {
      return;
    }
    let worker_type = if output_module {
      "\"module\""
    } else {
      "undefined"
    };
    let (prefix, suffix) = match options_kind {
      Some(ParsedNewWorkerOptionsKind::SharedWorkerString) => {
        ("{ name: ".to_string(), format!(", type: {worker_type} }}"))
      }
      Some(ParsedNewWorkerOptionsKind::SharedWorkerUnknown) => {
        let string_options = if output_module {
          format!("{{ name: options, type: {worker_type} }}")
        } else {
          "options".to_string()
        };
        (
          format!(
            "(function(options) {{ return typeof options === \"string\" ? {string_options} : \
             Object.assign({{}}, options, {{ type: {worker_type} }}); }})("
          ),
          ")".to_string(),
        )
      }
      _ => (
        "Object.assign({}, ".to_string(),
        format!(", {{ type: {worker_type} }})"),
      ),
    };
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      (options_range.0, options_range.0).into(),
      prefix.into(),
    )));
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      (options_range.1, options_range.1).into(),
      suffix.into(),
    )));
  } else if options_range.is_none() && output_module {
    let insert_position = first_arg.span(ast).real_hi();
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      (insert_position, insert_position).into(),
      ", { type: \"module\" }".into(),
    )));
  }
}

fn is_worklet_syntax(syntax: &str) -> bool {
  syntax.ends_with("Worklet.addModule")
}

fn is_node_worker_source(source: &str) -> bool {
  matches!(source, "worker_threads" | "node:worker_threads")
}

fn handle_worker(
  parser: &mut JavascriptParser,
  args: SubRange<Argument>,
  span: Span,
  is_shared_worker: bool,
) -> Option<(
  ParsedNewWorkerPath,
  Option<ParsedNewWorkerOptions>,
  Argument,
  bool,
)> {
  let ast = parser.ast.ast;
  if let Some(argument) = ast.first(args)
    && let ArgumentData::Expr(expression) = ast.argument_data(argument)
  {
    let mut need_new_url = false;
    let path = if let Some(new_url_expr) = expression.as_new_expression(ast)
      && let Some((request, start, end)) = get_url_request(parser, new_url_expr)
    {
      let new_url_arguments = new_url_expr.arguments(ast);
      let range_request = ast.second(new_url_arguments).and_then(|_| {
        ast
          .first(new_url_arguments)
          .map(|argument| (argument.span(ast).real_lo(), argument.span(ast).real_hi()))
      });
      ParsedNewWorkerPath {
        range: (start, end),
        range_request,
        value: request,
      }
    } else if let Some(member_expr) = expression.as_member_expression(ast)
      && is_meta_url(parser, member_expr)
    {
      need_new_url = true;
      let span = member_expr.span(ast);
      ParsedNewWorkerPath {
        range: (span.real_lo(), span.real_hi()),
        range_request: None,
        value: Url::from_file_path(parser.resource_data.resource())
          .expect("should be a path")
          .to_string(),
      }
    } else {
      return None;
    };
    let mut options = ast
      .second(args)
      // new Worker(new URL("worker.js"), options)
      .map(|arg| parse_new_worker_options(parser, arg, is_shared_worker));

    let import_options = expression
      .as_new_expression(ast)
      .and_then(|new_url_expr| {
        ast.first(new_url_expr.arguments(ast)).and_then(|argument| {
          // new Worker(new URL(/* options */ "worker.js"))
          parse_new_worker_options_from_comments(parser, argument.span(ast), new_url_expr.span(ast))
        })
      })
      .or_else(|| {
        // new Worker(/* options */ new URL("worker.js"))
        parse_new_worker_options_from_comments(parser, argument.span(ast), span)
      });

    if import_options
      .as_ref()
      .and_then(|options| options.ignored)
      .is_some_and(|i| i)
    {
      return None;
    }

    if let Some(name) = import_options.and_then(|options| options.name) {
      if let Some(options) = &mut options {
        options.name = Some(name);
      } else {
        options = Some(ParsedNewWorkerOptions {
          range: None,
          name: Some(name),
          kind: ParsedNewWorkerOptionsKind::Object,
        });
      }
    }

    Some((path, options, argument, need_new_url))
  } else {
    None
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkerPluginInner {
  new_syntax: FxHashSet<String>,
  call_syntax: FxHashSet<String>,
  from_new_syntax: FxHashSet<(String, String)>,
  from_call_syntax: FxHashSet<(String, String)>,
  pattern_syntax: FxHashMap<String, FxHashSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPlugin {
  inner: Arc<WorkerPluginInner>,
  url_mode: Option<JavascriptParserWorkerUrl>,
}

const WORKER_SPECIFIER_TAG: &str = "_identifier__worker_specifier_tag__";
const DEFAULT_SYNTAX: [&str; 4] = [
  "Worker",
  "SharedWorker",
  "navigator.serviceWorker.register()",
  "Worker from worker_threads",
];

static DEFAULT_WORKER_PLUGIN: LazyLock<Arc<WorkerPluginInner>> = LazyLock::new(|| {
  let mut worker_plugin = WorkerPluginInner::empty();
  for syntax in DEFAULT_SYNTAX {
    worker_plugin.handle_syntax(syntax);
  }
  Arc::new(worker_plugin)
});

#[derive(Debug, Clone)]
struct WorkerSpecifierData {
  key: Atom,
}

impl WorkerPluginInner {
  fn empty() -> Self {
    Self {
      new_syntax: FxHashSet::default(),
      call_syntax: FxHashSet::default(),
      from_new_syntax: FxHashSet::default(),
      from_call_syntax: FxHashSet::default(),
      pattern_syntax: FxHashMap::default(),
    }
  }

  fn merge(&mut self, other: &Self) {
    self.new_syntax.extend(other.new_syntax.iter().cloned());
    self.call_syntax.extend(other.call_syntax.iter().cloned());
    self
      .from_new_syntax
      .extend(other.from_new_syntax.iter().cloned());
    self
      .from_call_syntax
      .extend(other.from_call_syntax.iter().cloned());
    for (pattern, members) in &other.pattern_syntax {
      self
        .pattern_syntax
        .entry(pattern.clone())
        .or_default()
        .extend(members.iter().cloned());
    }
  }

  fn handle_syntax(&mut self, syntax: &str) {
    if let Some(syntax) = syntax.strip_prefix('*')
      && let Some(first_dot) = syntax.find('.')
      && let Some(syntax) = syntax.strip_suffix("()")
    {
      let pattern = &syntax[0..first_dot];
      let members = &syntax[first_dot + 1..];
      if let Some(value) = self.pattern_syntax.get_mut(pattern) {
        value.insert(members.to_string());
      } else {
        self.pattern_syntax.insert(
          pattern.to_string(),
          FxHashSet::from_iter([members.to_string()]),
        );
      }
    } else if let Some(syntax) = syntax.strip_suffix("()") {
      self.call_syntax.insert(syntax.to_string());
    } else if let Some(((ids, is_call), source)) = worker_from(syntax) {
      if is_call {
        self
          .from_call_syntax
          .insert((ids.to_string(), source.to_string()));
      } else {
        self
          .from_new_syntax
          .insert((ids.to_string(), source.to_string()));
      }
    } else {
      self.new_syntax.insert(syntax.to_string());
    }
  }
}

impl WorkerPlugin {
  pub fn new(options: &JavascriptParserWorkerOptions) -> Self {
    let default_syntax = ["...".to_string()];
    let syntax_list = options.alias.as_deref().unwrap_or(&default_syntax);
    if syntax_list.len() == 1 && syntax_list[0] == "..." {
      return Self {
        inner: DEFAULT_WORKER_PLUGIN.clone(),
        url_mode: options.url,
      };
    }

    let mut inner = WorkerPluginInner::empty();
    for syntax in syntax_list {
      if syntax == "..." {
        inner.merge(&DEFAULT_WORKER_PLUGIN);
      } else {
        inner.handle_syntax(syntax);
      }
    }
    Self {
      inner: Arc::new(inner),
      url_mode: options.url,
    }
  }
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for WorkerPlugin {
  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    decl: VariableDeclarator,
    _statement: VariableDeclaration,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if let Some(ident) = decl.id(ast).as_binding_identifier(ast)
      && self
        .inner
        .pattern_syntax
        .contains_key(ast.get_utf8(ident.name(ast)))
    {
      let key = Atom::from(ast.get_utf8(ident.name(ast)));
      parser.tag_variable(
        key.clone(),
        WORKER_SPECIFIER_TAG,
        Some(WorkerSpecifierData { key }),
      );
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
    if self.inner.pattern_syntax.contains_key(for_name) {
      let key = Atom::from(ident.name(parser.ast.ast));
      parser.tag_variable(
        key.clone(),
        WORKER_SPECIFIER_TAG,
        Some(WorkerSpecifierData { key }),
      );
      return Some(true);
    }
    None
  }

  fn call_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    for_name: &str,
    members: &[Atom],
    _members_optionals: &[bool],
    _member_ranges: &[Span],
  ) -> Option<bool> {
    if for_name != WORKER_SPECIFIER_TAG {
      return None;
    }
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let data = WorkerSpecifierData::downcast(tag_info.data.clone()?);
    let members = members.iter().map(|id| id.as_str()).join(".");
    let is_worklet = is_worklet_syntax(&format!("{}.{}", data.key, members));
    if let Some(value) = self.inner.pattern_syntax.get(data.key.as_str())
      && value.contains(&members)
    {
      let ast = parser.ast.ast;
      let span = call_expr.span(ast);
      let arguments = call_expr.arguments(ast);
      return handle_worker(parser, arguments, span, false).map(
        |(parsed_path, parsed_options, first_arg, need_new_url)| {
          add_dependencies(
            parser,
            span,
            first_arg,
            parsed_path,
            parsed_options,
            need_new_url,
            WorkerDependencySettings {
              is_worklet,
              is_node_worker: false,
              url_mode: self.url_mode,
            },
          );
          parser.walk_expression(call_expr.callee(ast));
          if let Some(argument) = ast.second(arguments) {
            parser.walk_arguments(std::iter::once(argument));
          }
          true
        },
      );
    }
    None
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    if for_name == ESM_SPECIFIER_TAG {
      let tag_info = parser
        .definitions_db
        .expect_get_tag_info(parser.current_tag_info?);
      let settings = ESMSpecifierData::downcast(tag_info.data.clone()?);
      let ids = settings.ids.iter().map(|id| id.as_str()).join(".");
      let is_worklet = is_worklet_syntax(&ids);
      if self
        .inner
        .from_call_syntax
        .contains(&(ids, settings.source.to_string()))
      {
        let ast = parser.ast.ast;
        let span = call_expr.span(ast);
        let arguments = call_expr.arguments(ast);
        return handle_worker(parser, arguments, span, false).map(
          |(parsed_path, parsed_options, first_arg, need_new_url)| {
            add_dependencies(
              parser,
              span,
              first_arg,
              parsed_path,
              parsed_options,
              need_new_url,
              WorkerDependencySettings {
                is_worklet,
                is_node_worker: is_node_worker_source(settings.source.as_str()),
                url_mode: self.url_mode,
              },
            );
            parser.walk_expression(call_expr.callee(ast));
            if let Some(argument) = ast.second(arguments) {
              parser.walk_arguments(std::iter::once(argument));
            }
            true
          },
        );
      }
      return None;
    }
    if !self.inner.call_syntax.contains(for_name) {
      return None;
    }
    let ast = parser.ast.ast;
    let span = call_expr.span(ast);
    let arguments = call_expr.arguments(ast);
    handle_worker(parser, arguments, span, false).map(
      |(parsed_path, parsed_options, first_arg, need_new_url)| {
        add_dependencies(
          parser,
          span,
          first_arg,
          parsed_path,
          parsed_options,
          need_new_url,
          WorkerDependencySettings {
            is_worklet: is_worklet_syntax(for_name),
            is_node_worker: false,
            url_mode: self.url_mode,
          },
        );
        parser.walk_expression(call_expr.callee(ast));
        if let Some(argument) = ast.second(arguments) {
          parser.walk_arguments(std::iter::once(argument));
        }
        true
      },
    )
  }

  fn new_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    new_expr: NewExpression,
    for_name: &str,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let span = new_expr.span(ast);
    let arguments = new_expr.arguments(ast);
    if for_name == ESM_SPECIFIER_TAG {
      let tag_info = parser
        .definitions_db
        .expect_get_tag_info(parser.current_tag_info?);
      let settings = ESMSpecifierData::downcast(tag_info.data.clone()?);
      let ids = settings.ids.iter().map(|id| id.as_str()).join(".");
      if self
        .inner
        .from_new_syntax
        .contains(&(ids, settings.source.to_string()))
      {
        return handle_worker(parser, arguments, span, false).map(
          |(parsed_path, parsed_options, first_arg, need_new_url)| {
            add_dependencies(
              parser,
              span,
              first_arg,
              parsed_path,
              parsed_options,
              need_new_url,
              WorkerDependencySettings {
                is_worklet: false,
                is_node_worker: is_node_worker_source(settings.source.as_str()),
                url_mode: self.url_mode,
              },
            );
            parser.walk_expression(new_expr.callee(ast));
            if let Some(argument) = ast.second(arguments) {
              parser.walk_arguments(std::iter::once(argument));
            }
            true
          },
        );
      }
      return None;
    }
    if !self.inner.new_syntax.contains(for_name) {
      return None;
    }
    handle_worker(parser, arguments, span, for_name == "SharedWorker").map(
      |(parsed_path, parsed_options, first_arg, need_new_url)| {
        add_dependencies(
          parser,
          span,
          first_arg,
          parsed_path,
          parsed_options,
          need_new_url,
          WorkerDependencySettings {
            is_worklet: false,
            is_node_worker: false,
            url_mode: self.url_mode,
          },
        );
        parser.walk_expression(new_expr.callee(ast));
        if let Some(argument) = ast.second(arguments) {
          parser.walk_arguments(std::iter::once(argument));
        }
        true
      },
    )
  }
}

fn worker_from(input: &str) -> Option<((&str, bool), &str)> {
  let end = memchr::memchr2(b' ', b'\t', input.as_bytes())?;
  if end == 0 {
    return None;
  }
  let (ident, rest) = input.split_at(end);
  let separator = [' ', '\t', '\r', '\n'];
  let rest = rest.trim_start_matches(separator).strip_prefix("from")?;
  let source = rest.trim_start_matches(separator);
  if source.is_empty() || source.len() == rest.len() {
    return None;
  }
  let ident = ident
    .strip_suffix("()")
    .map_or((ident, false), |ident| (ident, true));
  Some((ident, source))
}

#[test]
fn test_worker_from() {
  assert_eq!(
    worker_from("Worker from worker_threads"),
    Some((("Worker", false), "worker_threads"))
  );

  assert_eq!(
    worker_from("worker() from worker_threads"),
    Some((("worker", true), "worker_threads"))
  );

  assert_eq!(
    worker_from("()() from worker_threads"),
    Some((("()", true), "worker_threads"))
  );
}

#[test]
fn test_default_worker_syntax_matches_explicit_syntax() {
  let explicit_syntax = DEFAULT_SYNTAX
    .iter()
    .map(|syntax| syntax.to_string())
    .collect::<Vec<_>>();

  assert_eq!(
    WorkerPlugin::new(&JavascriptParserWorkerOptions::new(
      vec!["...".to_string()],
      None
    )),
    WorkerPlugin::new(&JavascriptParserWorkerOptions::new(explicit_syntax, None))
  );
}

#[test]
fn test_default_worker_syntax_reuses_shared_inner() {
  let worker_plugin = WorkerPlugin::new(&JavascriptParserWorkerOptions::new(
    vec!["...".to_string()],
    None,
  ));

  assert!(Arc::ptr_eq(&worker_plugin.inner, &DEFAULT_WORKER_PLUGIN));
}
