use std::borrow::Cow;

use cow_utils::CowUtils;
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use smallvec::SmallVec;
use swc_next_ecma_ast::{CallExpression, GetSpan};

use super::JavascriptParserPlugin;
use crate::{utils::eval::BasicEvaluatedExpression, visitors::JavascriptParser};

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
    if property == INDEXOF_METHOD_NAME && param.is_string() {
      let arg1 = (!args.is_empty()).then_some(true).and_then(|_| {
        let arg = parser.evaluate_expression(ast.first(args)?.as_expr(ast)?);
        arg.is_string().then_some(arg)
      });

      let arg2 = (args.len() >= 2).then_some(true).and_then(|_| {
        let arg = parser.evaluate_expression(ast.second(args)?.as_expr(ast)?);
        arg.is_number().then_some(arg)
      });

      if let Some(result) = arg1.map(|arg1| {
        mock_javascript_indexof(param.string(), arg1.string(), arg2.map(|a| a.number()))
      }) {
        let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        res.set_number(result as f64);
        res.set_side_effects(param.could_have_side_effects());
        return Some(res);
      }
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
          SLICE_METHOD_NAME => mock_javascript_slice(str, arg1.number()),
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
          // Only fold simple non-negative, ordered indices for slice.
          SLICE_METHOD_NAME => {
            let start = arg1.number();
            let end = arg2.number();
            if start < 0.0 || end < 0.0 || end < start {
              return None;
            }
            mock_javascript_slice_range(str, start, end)
          }
          // substring has distinct semantics (clamps negatives, swaps indices).
          SUBSTRING_METHOD_NAME => {
            mock_javascript_substring_range(str, arg1.number(), arg2.number())
          }
          SUBSTR_METHOD_NAME => mock_javascript_substr(str, arg1.number(), arg2.number()),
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
      if !arg1.is_string() && !arg1.is_regexp() {
        return None;
      }
      let arg2 = parser.evaluate_expression(ast.second(args)?.as_expr(ast)?);
      if !arg2.is_string() {
        return None;
      }
      let mut res = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
      // mock js replace
      let s: Cow<'_, str> = if arg1.is_string() {
        param.string().cow_replacen(arg1.string(), arg2.string(), 1)
      } else if arg1.regexp().1.contains('g') {
        let raw = arg1.regexp();
        let regexp = eval_regexp_to_regexp(&raw.0, &raw.1);
        Cow::Owned(regexp.replace_all(param.string(), arg2.string()))
      } else {
        let raw = arg1.regexp();
        let regexp = eval_regexp_to_regexp(&raw.0, &raw.1);
        Cow::Owned(regexp.replace(param.string(), arg2.string()))
      };
      res.set_string(s.into_owned());
      res.set_side_effects(param.could_have_side_effects());
      return Some(res);
    } else if property == CONCAT_METHOD_NAME && (param.is_string() || param.is_wrapped()) {
      let mut suffix_parts: SmallVec<[String; 4]> = SmallVec::new();
      let mut suffix_range: Option<(u32, u32)> = None;
      let mut suffix_side_effects = None;
      let mut has_unknown_params = false;
      let mut inner_exprs: Vec<BasicEvaluatedExpression<'p>> = Vec::new();
      for arg in ast.nodes(args).rev() {
        let arg_expr = parser.evaluate_expression(arg.as_expr(ast)?);
        if has_unknown_params || (!arg_expr.is_string() && !arg_expr.is_number()) {
          has_unknown_params = true;
          inner_exprs.push(arg_expr);
          continue;
        }
        let value = arg_expr.as_string()?;
        let range = arg_expr.range();
        suffix_range = Some((range.0, suffix_range.map_or(range.1, |range| range.1)));
        suffix_side_effects.get_or_insert_with(|| arg_expr.could_have_side_effects());
        suffix_parts.push(value);
      }
      // Keep reverse argument evaluation, but copy the constant suffix only once.
      let join_suffix = |prefix: &str| {
        let mut value =
          String::with_capacity(prefix.len() + suffix_parts.iter().map(String::len).sum::<usize>());
        value.push_str(prefix);
        for part in suffix_parts.iter().rev() {
          value.push_str(part);
        }
        value
      };
      if !has_unknown_params && param.is_string() {
        let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        eval.set_string(join_suffix(param.string()));
        eval
          .set_side_effects(suffix_side_effects.unwrap_or_else(|| param.could_have_side_effects()));
        return Some(eval);
      }
      let string_suffix = suffix_range.map(|range| {
        let mut eval = BasicEvaluatedExpression::with_range(range.0, range.1);
        eval.set_string(join_suffix(""));
        eval.set_side_effects(suffix_side_effects.expect("constant suffix"));
        eval
      });
      if has_unknown_params {
        let (prefix, inner) = if param.is_string() {
          inner_exprs.reverse();
          (Some(param.clone()), inner_exprs)
        } else if param.is_wrapped() {
          let (prefix, _, mut wrapped_inner_exprs) =
            param.clone().into_wrapped().expect("checked wrapped");
          inner_exprs.reverse();
          wrapped_inner_exprs.extend(inner_exprs);
          (prefix, wrapped_inner_exprs)
        } else {
          inner_exprs.reverse();
          (None, inner_exprs)
        };
        let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        eval.set_wrapped(prefix, string_suffix, inner);
        return Some(eval);
      } else if param.is_wrapped() {
        let (prefix, postfix, mut inner) = param.clone().into_wrapped().expect("checked wrapped");
        let postfix = string_suffix.or(postfix);
        inner.extend(inner_exprs);
        let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
        eval.set_wrapped(prefix, postfix, inner);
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

fn mock_javascript_slice(str: &str, number: f64) -> String {
  if number == f64::INFINITY {
    String::new()
  } else if number == f64::NEG_INFINITY || number.is_nan() {
    str.to_string()
  } else {
    let chars: Vec<char> = str.chars().collect();
    let len = chars.len() as isize;
    let n = number.trunc() as isize;
    if n >= len {
      String::new()
    } else if n >= 0 {
      chars[n as usize..].iter().collect()
    } else if n.unsigned_abs() >= len as usize {
      str.to_string()
    } else {
      let start = len - n.unsigned_abs() as isize;
      chars[start as usize..].iter().collect()
    }
  }
}

/// JS slice(start, end) / substring(start, end): [start, end), indices truncated to i32.
fn mock_javascript_slice_range(str: &str, start: f64, end: f64) -> String {
  let chars: Vec<char> = str.chars().collect();
  let len = chars.len() as i32;
  let mut s = start.trunc() as i32;
  let mut e = end.trunc() as i32;
  if s < 0 {
    s = 0;
  }
  if s > len {
    s = len;
  }
  if e < 0 {
    e = 0;
  }
  if e > len {
    e = len;
  }
  if s >= e {
    return String::new();
  }
  chars[s as usize..e as usize].iter().collect()
}

/// JS substr(start, length): from start take length chars. length undefined = to end.
fn mock_javascript_substr(str: &str, start: f64, length: f64) -> String {
  let chars: Vec<char> = str.chars().collect();
  let len = chars.len() as i32;
  let mut s = start.trunc() as i32;
  let length_i = length.trunc() as i32;
  if s < 0 {
    s = len.saturating_add(s);
  }
  if s < 0 {
    s = 0;
  }
  if s >= len || length_i <= 0 {
    return String::new();
  }
  let count = length_i.min(len.saturating_sub(s)) as usize;
  chars[s as usize..(s as usize + count)].iter().collect()
}

/// JS substring(start, end) with clamping and index swapping.
fn mock_javascript_substring_range(str: &str, start: f64, end: f64) -> String {
  let chars: Vec<char> = str.chars().collect();
  let len = chars.len() as f64;
  let mut start = if start.is_nan() || start < 0.0 {
    0.0
  } else if start > len {
    len
  } else {
    start
  };
  let mut end = if end.is_nan() || end < 0.0 {
    0.0
  } else if end > len {
    len
  } else {
    end
  };
  if start > end {
    std::mem::swap(&mut start, &mut end);
  }
  let s = start.trunc() as usize;
  let e = end.trunc() as usize;
  if s >= e {
    return String::new();
  }
  chars[s..e].iter().collect()
}

#[test]
fn test_mock_javascript_slice() {
  assert_eq!(mock_javascript_slice("123", 0.), "123".to_string());
  assert_eq!(mock_javascript_slice("123", 0.1), "123".to_string());
  assert_eq!(mock_javascript_slice("123", 1.1), "23".to_string());
  assert_eq!(mock_javascript_slice("123", f64::INFINITY), String::new());
  assert_eq!(mock_javascript_slice("123", f64::NAN), "123".to_string());
  assert_eq!(mock_javascript_slice("123", 3.), String::new());
  assert_eq!(mock_javascript_slice("123", -0.), "123".to_string());
  assert_eq!(
    mock_javascript_slice("123", f64::NEG_INFINITY),
    "123".to_string()
  );
  assert_eq!(mock_javascript_slice("123", -1.), "3".to_string());
  assert_eq!(mock_javascript_slice("123", -2.2), "23".to_string());
  assert_eq!(mock_javascript_slice("123", -3.), "123".to_string());
}

#[test]
fn test_mock_javascript_slice_range() {
  // Basic positive ranges
  assert_eq!(
    mock_javascript_slice_range("abcdef", 0.0, 6.0),
    "abcdef".to_string()
  );
  assert_eq!(
    mock_javascript_slice_range("abcdef", 1.0, 3.0),
    "bc".to_string()
  );
  // Fractional indices are truncated
  assert_eq!(
    mock_javascript_slice_range("abcdef", 2.4, 4.9),
    "cd".to_string()
  );
  // Empty when start >= end
  assert_eq!(
    mock_javascript_slice_range("abcdef", 3.0, 3.0),
    String::new()
  );
}

fn mock_javascript_indexof(str: &str, sub: &str, start: Option<f64>) -> i32 {
  let mut start_pos = start.unwrap_or_default().trunc() as i32;
  if start_pos < 0 {
    start_pos = 0_i32;
  }
  if start_pos >= str.len() as i32 {
    return -1_i32;
  }

  if let Some(pos) = str[(start_pos as usize)..].find(sub) {
    (pos as i32) + start_pos
  } else {
    -1_i32
  }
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
  assert_eq!(mock_javascript_substr("abcdef", 1.0, 2.0), "bc".to_string());
  // Length larger than remaining string clamps to end
  assert_eq!(
    mock_javascript_substr("abcdef", 0.0, 10.0),
    "abcdef".to_string()
  );
  // Negative start counts from the end
  assert_eq!(
    mock_javascript_substr("abcdef", -2.0, 2.0),
    "ef".to_string()
  );
  // Start beyond length or non-positive length yields empty
  assert_eq!(mock_javascript_substr("abcdef", 10.0, 2.0), String::new());
  assert_eq!(mock_javascript_substr("abcdef", 2.0, 0.0), String::new());
}
