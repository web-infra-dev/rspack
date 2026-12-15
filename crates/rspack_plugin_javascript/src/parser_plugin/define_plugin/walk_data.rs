use std::{
  borrow::Cow,
  sync::{Arc, LazyLock},
};

use regex::Regex;
use rspack_error::Diagnostic;
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{ExprData, GetSpan, SourceType};
use swc_next_ecma_parser::{FragmentContext, NoTokenParserConfig, Options, Parser};

use super::{ConflictingValuesError, DefineValue, VALUE_DEP_PREFIX, utils::code_to_string};
use crate::{
  utils::eval::{
    BasicEvaluatedExpression, eval_source_with_warning, evaluate_to_boolean, evaluate_to_null,
    evaluate_to_number, evaluate_to_string,
  },
  visitors::JavascriptParser,
};

static TYPEOF_OPERATOR_REGEXP: LazyLock<Regex> =
  LazyLock::new(|| Regex::new("^typeof\\s+").expect("should init `TYPEOF_OPERATOR_REGEXP`"));

#[derive(Debug)]
pub(crate) enum DefineLiteral {
  Null,
  Bool(bool),
  Number(f64),
  String(String),
}

impl DefineLiteral {
  fn from_code(code: &Value) -> Option<Self> {
    // Define's string values contain JavaScript source, including any quotes.
    // Only accept a complete literal token. Keep operators, comments and ASI
    // sensitive whitespace on the ordinary source-replacement path.
    let source = code_to_string(code, None, None);
    match source.as_ref() {
      "null" => return Some(Self::Null),
      "true" => return Some(Self::Bool(true)),
      "false" => return Some(Self::Bool(false)),
      _ => {}
    }
    match source.as_bytes().first()? {
      b'0'..=b'9' | b'.' | b'\'' | b'"' => {}
      _ => return None,
    }
    let allocator = Allocator::new();
    let ctx = Parser::init(
      &allocator,
      &source,
      Options {
        source_type: SourceType::Module,
        ..Default::default()
      },
      NoTokenParserConfig,
    )
    .parse_expression_fragment(FragmentContext::TopLevel)
    .ok()?;
    // SAFETY: Read the finished fragment while its context and arena are alive.
    let ast = unsafe { ctx.ast() };
    let expr = ast.root_expression();
    let span = expr.span(ast);
    if span.start != 0 || span.end as usize != source.len() {
      return None;
    }
    match ast.expr_data(expr) {
      ExprData::StringLiteral(s) => Some(Self::String(
        ast.get_wtf8(s.value(ast)).as_str()?.to_owned(),
      )),
      ExprData::NumericLiteral(n) => Some(Self::Number(n.value(ast))),
      _ => None,
    }
  }

  pub(crate) fn evaluate(
    &self,
    wrap_typeof: bool,
    start: u32,
    end: u32,
  ) -> BasicEvaluatedExpression<'static> {
    if wrap_typeof {
      let name = match self {
        Self::Null => "object",
        Self::Bool(_) => "boolean",
        Self::Number(_) => "number",
        Self::String(_) => "string",
      };
      return evaluate_to_string(name, start, end);
    }
    match self {
      Self::Null => evaluate_to_null(start, end),
      Self::Bool(value) => evaluate_to_boolean(*value, start, end),
      Self::Number(value) => evaluate_to_number(*value, start, end),
      Self::String(value) => evaluate_to_string(value.clone(), start, end),
    }
  }
}

#[derive(Debug)]
pub(super) struct DefineRecord {
  pub name: Arc<str>,
  pub code: Value,
  literal: Option<Arc<DefineLiteral>>,
}

impl DefineRecord {
  pub(super) fn evaluate<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    wrap_typeof: bool,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if let Some(literal) = &self.literal {
      return Some(literal.evaluate(wrap_typeof, start, end));
    }
    let code = code_to_string(&self.code, None, None);
    let source = if wrap_typeof {
      Cow::Owned(format!("typeof ({code})"))
    } else {
      code
    };
    let mut evaluated = eval_source_with_warning(parser, source, "DefinePlugin", |_| {
      let message = format!(
        "The value for '{}' is not a valid JavaScript expression.",
        self.name
      );
      let help = self.code.as_str().map(|value| {
        format!(
          "If you meant to define a string, use JSON.stringify({}).",
          json!(value)
        )
      });
      (message, help)
    })?;
    evaluated.set_range(start, end);
    Some(evaluated)
  }
}

#[derive(Debug)]
pub(super) struct DefineCacheEntry {
  pub key: String,
  pub value: String,
}

pub(crate) type LiteralRules =
  swc_next_ecma_transformer_plugins::DefinePlugin<(Arc<str>, Arc<DefineLiteral>)>;

/// Compiled once per plugin and shared by all modules.
#[derive(Debug, Default)]
pub(crate) struct DefineTable {
  pub literals: Option<LiteralRules>,
  pub(super) cache_entries: FxHashMap<Arc<str>, DefineCacheEntry>,
  pub(super) diagnostics: Vec<Diagnostic>,
  pub(super) rename_roots: FxHashMap<Arc<str>, Option<Arc<str>>>,
  pub(super) expressions: FxHashMap<Arc<str>, DefineRecord>,
  pub(super) typeof_expressions: FxHashMap<Arc<str>, DefineRecord>,
  pub(super) objects: FxHashMap<Arc<str>, Value>,
}

impl DefineTable {
  // A module without any of the free roots cannot need a Define rewrite.
  // Keep the normal walk for escaped identifiers or large configurations
  // rather than scanning the source once per key.
  pub(crate) fn may_match(&self, source: &str) -> bool {
    self.cache_entries.len() > 8
      || memchr::memmem::find(source.as_bytes(), br"\u").is_some()
      || self
        .expressions
        .keys()
        .chain(self.typeof_expressions.keys())
        .chain(self.objects.keys())
        .any(|key| {
          let root = key.split_once('.').map_or(key.as_ref(), |(root, _)| root);
          memchr::memmem::find(source.as_bytes(), root.as_bytes()).is_some()
        })
  }

  pub fn new(definitions: DefineValue) -> Self {
    let mut table = Self::default();
    table.cache_entries.reserve(definitions.len());
    for (name, value) in definitions {
      table.register("", &name, value);
    }
    if table.objects.is_empty() && table.typeof_expressions.is_empty() {
      table.literals = table.literal_rules();
    }
    table
  }

  fn literal_rules(&self) -> Option<LiteralRules> {
    let mut rules = LiteralRules::default();
    for (key, record) in &self.expressions {
      let root = key.split('.').next()?;
      // Meta properties, this, and bundler intrinsics have separate hooks.
      if matches!(
        root,
        "import" | "this" | "require" | "module" | "exports" | "undefined" | "NaN" | "Infinity"
      ) || root.starts_with("__webpack")
        || root.starts_with("__rspack")
      {
        return None;
      }
      rules.define(key, (Arc::clone(key), Arc::clone(record.literal.as_ref()?)));
    }
    Some(rules)
  }

  pub(crate) fn track_literal(&self, build_info: &mut rspack_core::BuildInfo, name: &str) {
    if let Some(entry) = self.cache_entries.get(name) {
      build_info
        .value_dependencies
        .entry(entry.key.clone())
        .or_insert_with(|| entry.value.clone());
    }
  }

  fn register(&mut self, prefix: &str, key: &str, value: Value) {
    let name = if prefix.is_empty() {
      Arc::<str>::from(key)
    } else {
      Arc::from(format!("{prefix}{key}"))
    };
    let serialized = value.to_string();
    if let Some(previous) = self.cache_entries.get(&name) {
      if previous.value != serialized {
        self.diagnostics.push(
          ConflictingValuesError(name.to_string(), previous.value.clone(), serialized)
            .into_diagnostic(),
        );
      }
    } else {
      self.cache_entries.insert(
        Arc::clone(&name),
        DefineCacheEntry {
          key: format!("{VALUE_DEP_PREFIX}{name}"),
          value: serialized,
        },
      );
    }

    match &value {
      Value::Object(properties) => {
        let prefix = format!("{name}.");
        for (key, property) in properties {
          self.register(&prefix, key, property.clone());
        }
      }
      Value::Array(elements) => {
        let prefix = format!("{name}.");
        for (index, element) in elements.iter().enumerate() {
          self.register(
            &prefix,
            rspack_util::itoa::Buffer::new().format(index),
            element.clone(),
          );
        }
      }
      _ => {
        // A dotted key can be renamed only if its root is free in this scope.
        if let Some((root, _)) = key.split_once('.') {
          let root = Arc::<str>::from(root);
          for (dot, _) in key.match_indices('.') {
            let path = Arc::from(&name[..prefix.len() + dot]);
            self.rename_roots.insert(path, Some(Arc::clone(&root)));
          }
        }
        self.register_expression(name, value);
        return;
      }
    }
    self.rename_roots.insert(Arc::clone(&name), None);
    self.objects.insert(name, value);
  }

  fn register_expression(&mut self, name: Arc<str>, code: Value) {
    // Keep the complete key for cache invalidation, but look up `typeof x` by `x`.
    let typeof_prefix_end = TYPEOF_OPERATOR_REGEXP
      .find(&name)
      .map(|prefix| prefix.end());
    let key = typeof_prefix_end.map_or_else(|| Arc::clone(&name), |end| Arc::from(&name[end..]));
    let literal = DefineLiteral::from_code(&code).map(Arc::new);
    let record = DefineRecord {
      name,
      code,
      literal,
    };
    if typeof_prefix_end.is_some() {
      self.typeof_expressions.insert(key, record);
    } else {
      self.rename_roots.insert(Arc::clone(&key), None);
      self.expressions.insert(key, record);
    }
  }
}
