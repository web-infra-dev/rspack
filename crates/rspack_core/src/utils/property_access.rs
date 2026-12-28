use rspack_intern::Atom;
use rspack_util::json_stringify_str;

use super::property_name::{is_reserved_identifier, is_safe_identifier};

fn render_property_access<const IN_COMMENT: bool>(
  result: &mut String,
  property: &str,
  optional: bool,
) {
  if is_safe_identifier(property) && !is_reserved_identifier(property) {
    let prefix = if optional { "?." } else { "." };
    result.reserve(prefix.len() + property.len());
    result.push_str(prefix);
    result.push_str(property);
  } else {
    let quoted = json_stringify_str(property);
    let prefix = if optional { "?.[" } else { "[" };
    result.reserve(prefix.len() + quoted.len() + 1);
    result.push_str(prefix);
    if IN_COMMENT {
      result.push_str(&super::escape_comment(&quoted));
    } else {
      result.push_str(&quoted);
    }
    result.push(']');
  }
}

pub fn property_access<S: AsRef<str>>(o: impl IntoIterator<Item = S>, start: usize) -> String {
  let mut result = String::new();
  append_property_access(&mut result, o.into_iter().skip(start));
  result
}

pub(crate) fn append_property_access<S: AsRef<str>>(
  result: &mut String,
  properties: impl IntoIterator<Item = S>,
) {
  for property in properties {
    render_property_access::<false>(result, property.as_ref(), false);
  }
}

// Estimate dot access. Quoted names and comment escapes may need more space.
pub(crate) fn property_access_comment_len(ids: &[Atom]) -> usize {
  if ids.is_empty() {
    return 0;
  }
  "/*  */".len() + ids.iter().map(|id| id.len() + 1).sum::<usize>()
}

pub(crate) fn append_property_access_comment(result: &mut String, ids: &[Atom]) {
  if ids.is_empty() {
    return;
  }
  result.push_str("/* ");
  for id in ids {
    render_property_access::<true>(result, id, false);
  }
  result.push_str(" */");
}

pub fn property_access_with_optional<S: AsRef<str>>(
  properties: impl IntoIterator<Item = S>,
  optionals: &[bool],
  start: usize,
) -> String {
  properties
    .into_iter()
    .skip(start)
    .enumerate()
    .fold(String::default(), |mut s, (i, p)| {
      let optional = optionals.get(i + start).copied().unwrap_or(false);
      render_property_access::<false>(&mut s, p.as_ref(), optional);
      s
    })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn test_property_access_basic() {
    assert_eq!(property_access(["a", "b", "c"], 0), ".a.b.c");
  }

  #[test]
  fn test_property_access_with_start() {
    assert_eq!(property_access(["a", "b", "c"], 1), ".b.c");
  }

  #[test]
  fn test_property_access_special_chars() {
    assert_eq!(property_access(["a-b", "c d"], 0), "[\"a-b\"][\"c d\"]");
  }

  #[test]
  fn test_property_access_reserved_words() {
    assert_eq!(
      property_access(["class", "default"], 0),
      "[\"class\"][\"default\"]"
    );
  }

  #[test]
  fn test_property_access_with_optional_all_required() {
    let props = vec!["a", "b", "c"];
    let optionals = vec![false, false, false];
    assert_eq!(
      property_access_with_optional(props, &optionals, 0),
      ".a.b.c"
    );
  }

  #[test]
  fn test_property_access_with_optional_all_optional() {
    let props = vec!["a", "b", "c"];
    let optionals = vec![true, true, true];
    assert_eq!(
      property_access_with_optional(props, &optionals, 0),
      "?.a?.b?.c"
    );
  }

  #[test]
  fn test_property_access_with_optional_mixed() {
    let props = vec!["a", "b", "c"];
    let optionals = vec![false, true, false];
    assert_eq!(
      property_access_with_optional(props, &optionals, 0),
      ".a?.b.c"
    );
  }

  #[test]
  fn test_property_access_with_optional_special_chars() {
    let props = vec!["a-b", "c"];
    let optionals = vec![true, false];
    assert_eq!(
      property_access_with_optional(props, &optionals, 0),
      "?.[\"a-b\"].c"
    );
  }

  #[test]
  fn test_property_access_with_optional_with_start() {
    let props = vec!["a", "b", "c"];
    let optionals = vec![false, true, true];
    assert_eq!(
      property_access_with_optional(props, &optionals, 1),
      "?.b?.c"
    );
  }

  #[test]
  fn test_property_access_with_optional_empty_optionals() {
    let props = vec!["a", "b"];
    let optionals: Vec<bool> = vec![];
    assert_eq!(property_access_with_optional(props, &optionals, 0), ".a.b");
  }
}
