use std::sync::Arc;

use rustc_hash::FxHashSet;
use serde_json::Value;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{ExprData, UnaryOperator};
use swc_next_ecma_parser::{FragmentContext, NoTokenParserConfig, Options, Parser};

use crate::utils::eval::BasicEvaluatedExpression;

#[derive(Debug, Clone, PartialEq)]
pub enum DefineLiteral {
  Undefined,
  Null,
  Bool(bool),
  Number(f64),
  String(Arc<str>),
}

impl DefineLiteral {
  pub(super) fn from_code(code: &Value) -> Option<Self> {
    match code {
      Value::Null => Some(Self::Null),
      Value::Bool(value) => Some(Self::Bool(*value)),
      Value::Number(value) => value.as_f64().map(Self::Number),
      Value::String(source) => Self::from_source(source),
      Value::Array(_) | Value::Object(_) => None,
    }
  }

  fn from_source(source: &str) -> Option<Self> {
    let allocator = Allocator::default();
    let ast = Parser::init(
      &allocator,
      source,
      Options {
        preserve_parens: false,
        ..Options::default()
      },
      NoTokenParserConfig,
    )
    .parse_expression_fragment(FragmentContext::TopLevel)
    .ok()?;
    ast.with(|ast| {
      let expression = ast.root_expression();
      match ast.expr_data(expression) {
        ExprData::StringLiteral(string) => {
          let value = ast.get_wtf8(string.value(ast));
          std::str::from_utf8(value.as_bytes())
            .ok()
            .map(|value| Self::String(value.into()))
        }
        ExprData::NumericLiteral(number) => Some(Self::Number(number.value(ast))),
        ExprData::BooleanLiteral(boolean) => Some(Self::Bool(boolean.value(ast))),
        ExprData::NullLiteral(_) => Some(Self::Null),
        ExprData::UnaryExpression(unary) => {
          let argument = ast.expr_data(unary.argument(ast));
          match (unary.operator(ast), argument) {
            (UnaryOperator::Negate, ExprData::NumericLiteral(number)) => {
              Some(Self::Number(-number.value(ast)))
            }
            (UnaryOperator::LogicalNot, ExprData::NumericLiteral(number)) => {
              Some(Self::Bool(!Self::Number(number.value(ast)).truthy()))
            }
            (UnaryOperator::Void, ExprData::NumericLiteral(_)) => Some(Self::Undefined),
            _ => None,
          }
        }
        _ => None,
      }
    })
  }

  pub fn truthy(&self) -> bool {
    match self {
      Self::Undefined | Self::Null => false,
      Self::Bool(value) => *value,
      Self::Number(value) => *value != 0.0 && !value.is_nan(),
      Self::String(value) => !value.is_empty(),
    }
  }

  pub fn nullish(&self) -> bool {
    matches!(self, Self::Undefined | Self::Null)
  }

  pub fn type_of(&self) -> &'static str {
    match self {
      Self::Undefined => "undefined",
      Self::Null => "object",
      Self::Bool(_) => "boolean",
      Self::Number(_) => "number",
      Self::String(_) => "string",
    }
  }

  pub fn strict_equals(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
      (Self::Bool(left), Self::Bool(right)) => left == right,
      (Self::Number(left), Self::Number(right)) => left == right,
      (Self::String(left), Self::String(right)) => left == right,
      _ => false,
    }
  }

  pub fn loose_equals(&self, other: &Self) -> Option<bool> {
    if self.nullish() || other.nullish() {
      return Some(self.nullish() && other.nullish());
    }
    if std::mem::discriminant(self) == std::mem::discriminant(other) {
      return Some(self.strict_equals(other));
    }
    None
  }

  pub(crate) fn to_evaluated<'a>(&self, start: u32, end: u32) -> BasicEvaluatedExpression<'a> {
    let mut evaluated = BasicEvaluatedExpression::with_range(start, end);
    match self {
      Self::Undefined => evaluated.set_undefined(),
      Self::Null => evaluated.set_null(),
      Self::Bool(value) => evaluated.set_bool(*value),
      Self::Number(value) => evaluated.set_number(*value),
      Self::String(value) => evaluated.set_string(value.to_string()),
    }
    evaluated
  }
}

#[derive(Debug, Default)]
pub(crate) struct OpaqueDefineNames {
  names: FxHashSet<Arc<str>>,
  unbounded: bool,
}

impl OpaqueDefineNames {
  pub(super) fn collect(&mut self, code: &Value) {
    match code {
      Value::String(source) => self.collect_source(source),
      Value::Array(items) => items.iter().for_each(|item| self.collect(item)),
      Value::Object(entries) => entries.values().for_each(|value| self.collect(value)),
      Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
  }

  fn collect_source(&mut self, source: &str) {
    if !source.is_ascii() {
      self.unbounded = true;
      return;
    }
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
      if is_identifier_start(bytes[index]) {
        let start = index;
        while index < bytes.len() && is_identifier_part(bytes[index]) {
          index += 1;
        }
        let word = &source[start..index];
        if word == "eval" {
          self.unbounded = true;
        }
        self.names.insert(word.into());
      } else if bytes[index].is_ascii_digit() {
        while index < bytes.len() && is_identifier_part(bytes[index]) {
          index += 1;
        }
      } else {
        index += 1;
      }
    }
  }

  pub(crate) fn is_unbounded(&self) -> bool {
    self.unbounded
  }

  pub(crate) fn contains(&self, name: &str) -> bool {
    self.names.contains(name)
  }
}

fn is_identifier_start(byte: u8) -> bool {
  byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_identifier_part(byte: u8) -> bool {
  byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}
