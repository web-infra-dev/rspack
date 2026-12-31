use std::{borrow::Cow, sync::Arc};

use itertools::Itertools as _;
use rspack_core::{ConstDependency, RuntimeGlobals, RuntimeRequirementsDependency};
use rspack_util::concat_string;
use serde_json::{Value, json};

use crate::visitors::{DestructuringAssignmentProperties, JavascriptParser};

pub fn add_const_dependency(
  parser: &mut JavascriptParser,
  code: Cow<str>,
  for_name: &str,
  start: u32,
  end: u32,
) {
  let code = if parser.in_short_hand {
    format!("{for_name}: {code}")
  } else {
    code.into_owned()
  };

  let requirements = if parser
    .parser_runtime_requirements
    .require_regex
    .is_match(&code)
  {
    Some(RuntimeGlobals::REQUIRE)
  } else if code.contains(parser.parser_runtime_requirements.require.as_ref()) {
    Some(RuntimeGlobals::REQUIRE_SCOPE)
  } else {
    None
  };
  parser.add_presentational_dependency(Arc::new(ConstDependency::new(
    (start, end).into(),
    code.into_boxed_str(),
  )));
  if let Some(requirements) = requirements {
    parser.add_presentational_dependency(Arc::new(RuntimeRequirementsDependency::add_only(
      requirements,
    )));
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
    Value::String(s) if asi_safe == Some(false) && s.starts_with('(') => {
      Cow::Owned(concat_string!(";", s))
    }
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
