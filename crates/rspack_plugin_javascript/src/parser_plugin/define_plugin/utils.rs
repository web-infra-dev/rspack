use std::{borrow::Cow, sync::Arc};

use itertools::Itertools as _;
use rspack_core::{ConstDependency, RuntimeGlobals, RuntimeRequirementsDependency};
use rspack_util::SpanExt;
use serde_json::{Value, json};
use swc_next_ecma_ast::Span;

use crate::visitors::{DestructuringAssignmentProperties, JavascriptParser, WalkMode};

pub(super) fn replace_define(
  parser: &mut JavascriptParser,
  code: Cow<str>,
  for_name: &str,
  span: Span,
) {
  let (start, end) = (span.real_lo(), span.real_hi());
  let code = if parser.in_short_hand {
    Cow::Owned(format!("{for_name}: {code}"))
  } else {
    code
  };
  let runtime = &parser.parser_runtime_requirements;
  let requirement = if runtime.require_regex.is_match(&code) {
    Some(RuntimeGlobals::REQUIRE)
  } else if code.contains(runtime.require.as_ref()) {
    Some(RuntimeGlobals::REQUIRE_SCOPE)
  } else {
    None
  };

  if let WalkMode::RewriteDefines {
    source,
    runtime_requirements,
  } = &mut parser.walk_mode
  {
    if parser.source.get(start as usize..end as usize) != Some(code.as_ref()) {
      source.replace(start, end, code.into_owned(), None);
    }
    if let Some(requirement) = requirement {
      runtime_requirements.insert(requirement);
    }
  } else {
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      (start, end).into(),
      code.into_owned().into_boxed_str(),
    )));
    if let Some(requirement) = requirement {
      parser.add_presentational_dependency(Arc::new(RuntimeRequirementsDependency::add_only(
        requirement,
      )));
    }
  }
}

pub fn code_to_string<'a>(
  code: &'a Value,
  asi_safe: Option<bool>,
  obj_keys: Option<&DestructuringAssignmentProperties>,
) -> Cow<'a, str> {
  fn wrap_ansi(code: Cow<str>, is_arr: bool, asi_safe: Option<bool>) -> Cow<str> {
    match asi_safe {
      Some(true) if is_arr => code,
      Some(true) => Cow::Owned(format!("({code})")),
      Some(false) if is_arr => Cow::Owned(format!(";{code}")),
      Some(false) => Cow::Owned(format!(";({code})")),
      None => code,
    }
  }

  match code {
    Value::Null => Cow::Borrowed("null"),
    Value::String(s) => Cow::Borrowed(s),
    Value::Bool(b) => Cow::Borrowed(if *b { "true" } else { "false" }),
    Value::Number(n) => Cow::Owned(n.to_string()),
    Value::Array(arr) => {
      let elements = arr
        .iter()
        .map(|code| code_to_string(code, None, None))
        .join(",");
      wrap_ansi(Cow::Owned(format!("[{elements}]")), true, asi_safe)
    }
    Value::Object(obj) => {
      let elements = obj
        .iter()
        .filter_map(|(key, value)| {
          if obj_keys.is_none_or(|keys| keys.iter().any(|prop| prop.id.as_str() == key)) {
            Some(format!(
              "{}:{}",
              json!(key),
              code_to_string(value, None, None)
            ))
          } else {
            None
          }
        })
        .join(",");
      wrap_ansi(Cow::Owned(format!("{{ {elements} }}")), false, asi_safe)
    }
  }
}
