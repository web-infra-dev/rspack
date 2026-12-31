use std::borrow::Cow;

use cow_utils::CowUtils;
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use smallvec::SmallVec;
use swc_next_ecma_ast::{CallExpression, GetSpan};

use super::JavascriptParserPlugin;
use crate::{
  utils::eval::{BasicEvaluatedExpression, WrappedData},
  visitors::JavascriptParser,
};

const SLICE_METHOD_NAME: &str = "slice";
const REPLACE_METHOD_NAME: &str = "replace";
const CONCAT_METHOD_NAME: &str = "concat";
const INDEXOF_METHOD_NAME: &str = "indexOf";
const SPLIT_METHOD_NAME: &str = "split";
const SUBSTR_METHOD_NAME: &str = "substr";
const SUBSTRING_METHOD_NAME: &str = "substring";

pub struct InitializeEvaluating;

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for InitializeEvaluating {
  fn evaluate_call_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    name: &str,
    expr: CallExpression,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if !matches!(name, "String" | "Number" | "Boolean") {
      return None;
    }

    let ast = parser.ast.ast;
    let args = expr.arguments(ast);
    if args.len() != 1 {
      return None;
    }
    let arg = parser.evaluate_expression(ast.first(args)?.as_expr(ast)?);
    let span = expr.span(ast);
    let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
    match name {
      "String" => {
        if let Some(s) = arg.as_string() {
          res.set_string(s);
          res.set_side_effects(arg.could_have_side_effects());
          return Some(res);
        }
      }
      "Number" => {
        if arg.is_compile_time_value()
          && let Some(n) = arg.as_number()
        {
          res.set_number(n);
          res.set_side_effects(arg.could_have_side_effects());
          return Some(res);
        }
      }
      "Boolean" => {
        if let Some(b) = arg.as_bool() {
          res.set_bool(b);
          res.set_side_effects(arg.could_have_side_effects());
          return Some(res);
        }
      }
      _ => {}
    }
    None
  }

  fn evaluate_call_expression_member(
    &self,
    parser: &mut crate::visitors::JavascriptParser<'p>,
    property: &str,
    expr: CallExpression,
    param: &BasicEvaluatedExpression<'p>,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    let ast = parser.ast.ast;
    let args = expr.arguments(ast);
    if ast
      .nodes(args)
      .any(|argument| argument.is_spread_element(ast))
    {
      return None;
    }
    let span = expr.span(ast);
    if property == INDEXOF_METHOD_NAME && param.is_string() && (args.len() == 1 || args.len() == 2)
    {
      let arg1 = parser.evaluate_expression(ast.first(args)?.as_expr(ast)?);
      if !arg1.is_string() || arg1.could_have_side_effects() {
        return None;
      }
      let start = if args.len() == 2 {
        let arg2 = parser.evaluate_expression(ast.second(args)?.as_expr(ast)?);
        if !arg2.is_number() || arg2.could_have_side_effects() {
          return None;
        }
        Some(arg2.number())
      } else {
        None
      };
      let result = mock_javascript_indexof(param.string(), arg1.string(), start);
      let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
      res.set_number(result as f64);
      res.set_side_effects(param.could_have_side_effects());
      return Some(res);
    } else if matches!(
      property,
      SLICE_METHOD_NAME | SUBSTR_METHOD_NAME | SUBSTRING_METHOD_NAME
    ) && param.is_string()
      && (args.len() == 1 || args.len() == 2)
    {
      let str = param.string();
      let arg1 = parser.evaluate_expression(ast.first(args)?.as_expr(ast)?);
      if !arg1.is_number() || arg1.could_have_side_effects() {
        return None;
      }
      let result = if args.len() == 1 {
        match property {
          SLICE_METHOD_NAME => mock_javascript_slice(str, arg1.number())?,
          // 1-arg forms of substr/substring have additional edge cases;
          // keep them unevaluated for now.
          SUBSTR_METHOD_NAME | SUBSTRING_METHOD_NAME => return None,
          _ => unreachable!(),
        }
      } else {
        let arg2 = parser.evaluate_expression(ast.second(args)?.as_expr(ast)?);
        if !arg2.is_number() || arg2.could_have_side_effects() {
          return None;
        }
        match property {
          SLICE_METHOD_NAME => mock_javascript_slice_range(str, arg1.number(), arg2.number())?,
          SUBSTRING_METHOD_NAME => {
            mock_javascript_substring_range(str, arg1.number(), arg2.number())?
          }
          SUBSTR_METHOD_NAME => mock_javascript_substr(str, arg1.number(), arg2.number())?,
          _ => unreachable!(),
        }
      };
      let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
      res.set_string(result);
      // param side effects are preserved; arg side effects are rejected above.
      res.set_side_effects(param.could_have_side_effects());
      return Some(res);
    } else if property == REPLACE_METHOD_NAME && param.is_string() && args.len() == 2 {
      let arg1 = parser.evaluate_expression(ast.first(args)?.as_expr(ast)?);
      if (!arg1.is_string() && !arg1.is_regexp()) || arg1.could_have_side_effects() {
        return None;
      }
      let arg2 = parser.evaluate_expression(ast.second(args)?.as_expr(ast)?);
      if !arg2.is_string() || arg2.could_have_side_effects() {
        return None;
      }
      let s = mock_javascript_replace(param.string(), &arg1, arg2.string())?;
      let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
      res.set_string(s);
      res.set_side_effects(param.could_have_side_effects());
      return Some(res);
    } else if property == CONCAT_METHOD_NAME && (param.is_string() || param.is_wrapped()) {
      if param.is_string() && param.could_have_side_effects() {
        return None;
      }
      let mut suffix_strings: SmallVec<[String; 4]> = SmallVec::new();
      let mut suffix_exprs: Vec<BasicEvaluatedExpression<'p>> = Vec::new();
      let mut has_unknown_params = false;
      let mut inner_exprs: Vec<BasicEvaluatedExpression<'p>> = Vec::new();
      for arg in ast.nodes(args).rev() {
        let arg_expr = parser.evaluate_expression(arg.as_expr(ast)?);
        if has_unknown_params
          || (!arg_expr.is_string() && !arg_expr.is_number())
          || arg_expr.could_have_side_effects()
        {
          has_unknown_params = true;
          inner_exprs.push(arg_expr);
          continue;
        }
        let value = arg_expr.as_string()?;
        suffix_strings.push(value);
        suffix_exprs.push(arg_expr);
      }
      let join_suffix = |prefix: &str| {
        let mut value = String::with_capacity(
          prefix.len() + suffix_strings.iter().map(String::len).sum::<usize>(),
        );
        value.push_str(prefix);
        for part in suffix_strings.iter().rev() {
          value.push_str(part);
        }
        value
      };
      if !has_unknown_params && param.is_string() {
        let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        eval.set_string(join_suffix(param.string()));
        return Some(eval);
      }
      suffix_exprs.reverse();
      let (string_suffix, string_suffix_parts) = if let Some(first) = suffix_exprs.first() {
        let range = first.range();
        let mut suffix = BasicEvaluatedExpression::with_range(range.0, range.1);
        suffix.set_string(join_suffix(""));
        let parts = if suffix_exprs.len() > 1 {
          suffix_exprs
        } else {
          Vec::new()
        };
        (Some(Box::new(suffix)), parts)
      } else {
        (None, Vec::new())
      };
      if has_unknown_params {
        let (prefix, prefix_parts, inner) = if param.is_string() {
          inner_exprs.reverse();
          (Some(Box::new(param.clone())), Vec::new(), inner_exprs)
        } else if param.is_wrapped() {
          let WrappedData {
            prefix,
            prefix_parts,
            postfix,
            postfix_parts,
            inner_expressions: mut wrapped_inner_exprs,
          } = param.clone().into_wrapped_data().expect("checked wrapped");
          WrappedData::push_affix_to_inner(postfix, postfix_parts, &mut wrapped_inner_exprs);
          inner_exprs.reverse();
          wrapped_inner_exprs.extend(inner_exprs);
          (prefix, prefix_parts, wrapped_inner_exprs)
        } else {
          inner_exprs.reverse();
          (None, Vec::new(), inner_exprs)
        };
        let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        eval.set_wrapped_data(WrappedData {
          prefix,
          prefix_parts,
          postfix: string_suffix,
          postfix_parts: string_suffix_parts,
          inner_expressions: inner,
        });
        return Some(eval);
      } else if param.is_wrapped() {
        let WrappedData {
          prefix,
          prefix_parts,
          postfix,
          postfix_parts,
          inner_expressions: mut inner,
        } = param.clone().into_wrapped_data().expect("checked wrapped");
        let (postfix, postfix_parts) = match (postfix, string_suffix) {
          (Some(old_postfix), Some(new_suffix)) if old_postfix.is_string() => {
            let range = old_postfix.range();
            let mut combined = BasicEvaluatedExpression::with_range(range.0, range.1);
            combined.set_string(join_suffix(old_postfix.string()));
            let mut parts = WrappedData::into_affix_parts(*old_postfix, postfix_parts);
            parts.extend(WrappedData::into_affix_parts(
              *new_suffix,
              string_suffix_parts,
            ));
            (Some(Box::new(combined)), parts)
          }
          (old_postfix, Some(new_suffix)) => {
            WrappedData::push_affix_to_inner(old_postfix, postfix_parts, &mut inner);
            (Some(new_suffix), string_suffix_parts)
          }
          (old_postfix, None) => (old_postfix, postfix_parts),
        };
        let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        eval.set_wrapped_data(WrappedData {
          prefix,
          prefix_parts,
          postfix,
          postfix_parts,
          inner_expressions: inner,
        });
        return Some(eval);
      }
    } else if property == SPLIT_METHOD_NAME && param.is_string() && args.len() == 1 {
      let arg = parser.evaluate_expression(ast.first(args)?.as_expr(ast)?);
      let array: Vec<String> = if arg.is_string() {
        param
          .string()
          .split(arg.string())
          .map(|s| s.to_owned())
          .collect()
      } else if arg.is_regexp() {
        let raw = arg.regexp();
        let regex = eval_regexp_to_regexp(&raw.0, &raw.1);
        let text = param.string();
        let mut parts = Vec::new();
        let mut start = 0;
        for found in regex.find_iter(text) {
          parts.push(text[start..found.start()].to_owned());
          start = found.end();
        }
        parts.push(text[start..].to_owned());
        parts
      } else {
        return None;
      };
      let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
      res.set_array(array);
      res.set_side_effects(param.could_have_side_effects());
      return Some(res);
    }

    None
  }
}

#[inline]
fn eval_regexp_to_regexp(expr: &str, flags: &str) -> regress::Regex {
  regress::Regex::with_flags(expr, flags).expect("should be an valid regexp")
}

fn mock_javascript_replace(
  input: &str,
  search: &BasicEvaluatedExpression,
  replacement: &str,
) -> Option<String> {
  if replacement.contains('$') {
    return None;
  }
  let s: Cow<'_, str> = if search.is_string() {
    input.cow_replacen(search.string(), replacement, 1)
  } else {
    let (pattern, flags) = search.regexp();
    if flags.contains('y') || flags.contains('v') {
      return None;
    }
    if !flags.contains('u')
      && (!input.is_ascii() || !pattern.is_ascii())
      && (input.chars().any(|c| c.len_utf16() > 1) || pattern.chars().any(|c| c.len_utf16() > 1))
    {
      return None;
    }
    let regexp = regress::Regex::with_flags(pattern, flags.as_str()).ok()?;
    if flags.contains('g') {
      Cow::Owned(regexp.replace_all(input, replacement))
    } else {
      Cow::Owned(regexp.replace(input, replacement))
    }
  };
  Some(s.into_owned())
}

fn resolve_slice_index(index: f64, len: usize) -> usize {
  if index.is_nan() || index == f64::NEG_INFINITY {
    return 0;
  }
  if index == f64::INFINITY {
    return len;
  }
  let int_index = index.trunc();
  if int_index < 0.0 {
    let offset = -int_index;
    if offset >= len as f64 {
      0
    } else {
      len - offset as usize
    }
  } else if int_index >= len as f64 {
    len
  } else {
    int_index as usize
  }
}

fn mock_javascript_slice(str: &str, start: f64) -> Option<String> {
  if str.is_ascii() {
    let from = resolve_slice_index(start, str.len());
    return Some(str[from..].to_owned());
  }
  let units: Vec<u16> = str.encode_utf16().collect();
  let from = resolve_slice_index(start, units.len());
  String::from_utf16(&units[from..]).ok()
}

/// JS slice(start, end) using UTF-16 code unit indices.
fn mock_javascript_slice_range(str: &str, start: f64, end: f64) -> Option<String> {
  if str.is_ascii() {
    let from = resolve_slice_index(start, str.len());
    let to = resolve_slice_index(end, str.len());
    return Some(if from >= to {
      String::new()
    } else {
      str[from..to].to_owned()
    });
  }
  let units: Vec<u16> = str.encode_utf16().collect();
  let from = resolve_slice_index(start, units.len());
  let to = resolve_slice_index(end, units.len());
  if from >= to {
    return Some(String::new());
  }
  String::from_utf16(&units[from..to]).ok()
}

/// JS substr(start, length) using UTF-16 code unit indices.
fn mock_javascript_substr(str: &str, start: f64, length: f64) -> Option<String> {
  let len = if str.is_ascii() {
    str.len()
  } else {
    str.encode_utf16().count()
  };
  let from = resolve_slice_index(start, len);
  if length.is_nan() || length <= 0.0 || from >= len {
    return Some(String::new());
  }
  let rem = len - from;
  let count = if length >= rem as f64 {
    rem
  } else {
    length.trunc() as usize
  };
  if str.is_ascii() {
    return Some(str[from..(from + count)].to_owned());
  }
  let units: Vec<u16> = str.encode_utf16().collect();
  String::from_utf16(&units[from..(from + count)]).ok()
}

/// JS substring(start, end) with clamping and index swapping using UTF-16 code unit indices.
fn mock_javascript_substring_range(str: &str, start: f64, end: f64) -> Option<String> {
  fn clamp_index(index: f64, len: usize) -> usize {
    if index.is_nan() || index <= 0.0 {
      0
    } else if index >= len as f64 {
      len
    } else {
      index.trunc() as usize
    }
  }
  if str.is_ascii() {
    let len = str.len();
    let mut from = clamp_index(start, len);
    let mut to = clamp_index(end, len);
    if from > to {
      std::mem::swap(&mut from, &mut to);
    }
    return Some(str[from..to].to_owned());
  }
  let units: Vec<u16> = str.encode_utf16().collect();
  let len = units.len();
  let mut from = clamp_index(start, len);
  let mut to = clamp_index(end, len);
  if from > to {
    std::mem::swap(&mut from, &mut to);
  }
  String::from_utf16(&units[from..to]).ok()
}

#[test]
fn test_mock_javascript_slice() {
  assert_eq!(mock_javascript_slice("123", 0.), Some("123".to_string()));
  assert_eq!(mock_javascript_slice("123", 0.1), Some("123".to_string()));
  assert_eq!(mock_javascript_slice("123", 1.1), Some("23".to_string()));
  assert_eq!(
    mock_javascript_slice("123", f64::INFINITY),
    Some(String::new())
  );
  assert_eq!(
    mock_javascript_slice("123", f64::NAN),
    Some("123".to_string())
  );
  assert_eq!(mock_javascript_slice("123", 3.), Some(String::new()));
  assert_eq!(mock_javascript_slice("123", -0.), Some("123".to_string()));
  assert_eq!(
    mock_javascript_slice("123", f64::NEG_INFINITY),
    Some("123".to_string())
  );
  assert_eq!(mock_javascript_slice("123", -1.), Some("3".to_string()));
  assert_eq!(mock_javascript_slice("123", -2.2), Some("23".to_string()));
  assert_eq!(mock_javascript_slice("123", -3.), Some("123".to_string()));
}

#[test]
fn test_mock_javascript_slice_range() {
  // Basic positive ranges
  assert_eq!(
    mock_javascript_slice_range("abcdef", 0.0, 6.0),
    Some("abcdef".to_string())
  );
  assert_eq!(
    mock_javascript_slice_range("abcdef", 1.0, 3.0),
    Some("bc".to_string())
  );
  // Fractional indices are truncated
  assert_eq!(
    mock_javascript_slice_range("abcdef", 2.4, 4.9),
    Some("cd".to_string())
  );
  // Empty when start >= end
  assert_eq!(
    mock_javascript_slice_range("abcdef", 3.0, 3.0),
    Some(String::new())
  );
}

fn mock_javascript_indexof(str: &str, sub: &str, start: Option<f64>) -> i32 {
  if sub.is_empty() {
    let len = str.encode_utf16().count();
    let start_pos = match start {
      None => 0,
      Some(n) if n.is_nan() || n <= 0.0 => 0,
      Some(n) if n >= len as f64 => len,
      Some(n) => n.trunc() as usize,
    };
    return start_pos as i32;
  }

  let start_utf16 = match start {
    None => 0,
    Some(n) if n.is_nan() || n <= 0.0 => 0,
    Some(n) if !n.is_finite() => return -1,
    Some(n) => {
      let t = n.trunc();
      if t >= str.len() as f64 {
        return -1;
      }
      t as usize
    }
  };

  let mut utf16_offset = 0usize;
  let mut byte_start = str.len();
  for (byte_idx, ch) in str.char_indices() {
    if utf16_offset >= start_utf16 {
      byte_start = byte_idx;
      break;
    }
    utf16_offset += ch.len_utf16();
  }
  if byte_start >= str.len() {
    return -1;
  }

  str[byte_start..].find(sub).map_or(-1, |rel_byte| {
    let match_utf16 = utf16_offset
      + str[byte_start..byte_start + rel_byte]
        .encode_utf16()
        .count();
    match_utf16 as i32
  })
}

#[test]
fn test_mock_javascript_indexof() {
  assert_eq!(mock_javascript_indexof("abcdefg", "cde", None), 2_i32);
  assert_eq!(mock_javascript_indexof("abcdefg", "ccc", None), -1_i32);
  assert_eq!(mock_javascript_indexof("abcdefg", "abcdefg", None), 0_i32);

  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(1_f64)),
    2_i32
  );
  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(1.1_f64)),
    2_i32
  );
  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(3_f64)),
    -1_i32
  );
  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(3.3_f64)),
    -1_i32
  );
  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(2.9_f64)),
    2_i32
  );

  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(7_f64)),
    -1_i32
  );

  assert_eq!(
    mock_javascript_indexof("abcdefg", "cde", Some(-1_f64)),
    2_i32
  );
}

#[test]
fn test_mock_javascript_substr() {
  // Basic positive start/length
  assert_eq!(
    mock_javascript_substr("abcdef", 1.0, 2.0),
    Some("bc".to_string())
  );
  // Length larger than remaining string clamps to end
  assert_eq!(
    mock_javascript_substr("abcdef", 0.0, 10.0),
    Some("abcdef".to_string())
  );
  // Negative start counts from the end
  assert_eq!(
    mock_javascript_substr("abcdef", -2.0, 2.0),
    Some("ef".to_string())
  );
  // Start beyond length or non-positive length yields empty
  assert_eq!(
    mock_javascript_substr("abcdef", 10.0, 2.0),
    Some(String::new())
  );
  assert_eq!(
    mock_javascript_substr("abcdef", 2.0, 0.0),
    Some(String::new())
  );
}
