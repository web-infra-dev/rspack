use rspack_util::{SpanExt, concat_string, ryu_js};
use smallvec::{SmallVec, smallvec};
use swc_next_ecma_ast::{
  BinaryExpression, BinaryOperator, GetSpan, LogicalExpression, LogicalOperator,
};

use crate::{
  parser_plugin::JavascriptParserPlugin,
  utils::eval::{BasicEvaluatedExpression, WrappedData},
  visitors::JavascriptParser,
};

#[inline]
fn handle_template_string_compare<'parser>(
  left: &BasicEvaluatedExpression,
  right: &BasicEvaluatedExpression,
  mut res: BasicEvaluatedExpression<'parser>,
  eql: bool,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let get_prefix = |parts: &Vec<BasicEvaluatedExpression>| {
    let mut value = vec![];
    for p in parts {
      if let Some(s) = p.as_string() {
        value.push(s);
      } else {
        break;
      }
    }
    value.concat()
  };
  let get_suffix = |parts: &Vec<BasicEvaluatedExpression>| {
    let mut value = vec![];
    for p in parts.iter().rev() {
      if let Some(s) = p.as_string() {
        value.push(s);
      } else {
        break;
      }
    }
    value.concat()
  };

  let prefix_res = {
    let left_prefix = get_prefix(left.parts());
    let right_prefix = get_prefix(right.parts());
    !left_prefix.starts_with(&right_prefix) && !right_prefix.starts_with(&left_prefix)
  };
  if prefix_res {
    res.set_bool(!eql);
    res.set_side_effects(left.could_have_side_effects() || right.could_have_side_effects());
    return Some(res);
  }

  let suffix_res = {
    let left_suffix = get_suffix(left.parts());
    let right_suffix = get_suffix(right.parts());
    !left_suffix.ends_with(&right_suffix) && !right_suffix.ends_with(&left_suffix)
  };
  if suffix_res {
    res.set_bool(!eql);
    res.set_side_effects(left.could_have_side_effects() || right.could_have_side_effects());
    return Some(res);
  }

  None
}

#[inline]
fn is_always_different(a: Option<bool>, b: Option<bool>) -> bool {
  match (a, b) {
    (Some(a), Some(b)) => a != b,
    _ => false,
  }
}

/// `eql` is `true` for `===` and `false` for `!==`
#[inline]
fn handle_strict_equality_comparison<'parser>(
  eql: bool,
  left: BasicEvaluatedExpression<'parser>,
  expr: BinaryExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  assert!(matches!(
    expr.operator(ast),
    BinaryOperator::StrictEqual | BinaryOperator::StrictNotEqual
  ));
  let right = scanner.evaluate_expression(expr.right(ast));
  let mut res =
    BasicEvaluatedExpression::with_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
  let left_const = left.is_compile_time_value();
  let right_const = right.is_compile_time_value();

  let common = |mut res: BasicEvaluatedExpression<'parser>| {
    res.set_bool(!eql);
    res.set_side_effects(left.could_have_side_effects() || right.could_have_side_effects());
    Some(res)
  };

  if left_const && right_const {
    res.set_bool(eql == left.compare_compile_time_value(&right));
    res.set_side_effects(left.could_have_side_effects() || right.could_have_side_effects());
    Some(res)
  } else if left.is_array() && right.is_array() {
    common(res)
  } else if left.is_template_string() && right.is_template_string() {
    handle_template_string_compare(&left, &right, res, eql)
  } else if is_always_different(left.as_bool(), right.as_bool())
    || is_always_different(left.as_nullish(), right.as_nullish())
  {
    common(res)
  } else {
    let left_primitive = left.is_primitive_type();
    let right_primitive = right.is_primitive_type();
    if left_primitive == Some(false) && (left_const || right_primitive == Some(true))
      || (right_primitive == Some(false) && (right_const || left_primitive == Some(true)))
    {
      common(res)
    } else {
      None
    }
  }
}

/// `eql` is `true` for `==` and `false` for `!=`
#[inline(always)]
fn handle_abstract_equality_comparison<'parser>(
  eql: bool,
  left: BasicEvaluatedExpression<'parser>,
  expr: BinaryExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  assert!(matches!(
    expr.operator(ast),
    BinaryOperator::Equal | BinaryOperator::NotEqual
  ));
  let right = scanner.evaluate_expression(expr.right(ast));
  let mut res =
    BasicEvaluatedExpression::with_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());

  let left_const = left.is_compile_time_value();
  let right_const = right.is_compile_time_value();

  if left_const && right_const {
    let left_nullish = left.is_null() || left.is_undefined();
    let right_nullish = right.is_null() || right.is_undefined();
    let equal = if left_nullish || right_nullish {
      left_nullish && right_nullish
    } else if std::mem::discriminant(&left.payload) == std::mem::discriminant(&right.payload) {
      left.compare_compile_time_value(&right)
    } else {
      return None;
    };
    res.set_bool(eql == equal);
    res.set_side_effects(left.could_have_side_effects() || right.could_have_side_effects());
    Some(res)
  } else if left.is_array() && right.is_array() {
    res.set_bool(!eql);
    res.set_side_effects(left.could_have_side_effects() || right.could_have_side_effects());
    Some(res)
  } else if left.is_template_string() && right.is_template_string() {
    handle_template_string_compare(&left, &right, res, eql)
  } else {
    None
  }
}

#[inline(always)]
fn handle_nullish_coalescing<'parser>(
  left: BasicEvaluatedExpression<'parser>,
  expr: LogicalExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  let left_nullish = left.as_nullish();
  match left_nullish {
    Some(true) => {
      let mut right = scanner.evaluate_expression(expr.right(ast));
      if left.could_have_side_effects() {
        right.set_side_effects(true)
      }
      right.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
      Some(right)
    }
    Some(false) => {
      let mut res = left;
      res.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
      Some(res)
    }
    _ => None,
  }
}

#[inline(always)]
fn handle_logical_or<'parser>(
  mut left: BasicEvaluatedExpression<'parser>,
  expr: LogicalExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  let left_bool = left.as_bool();
  match left_bool {
    Some(true) => {
      let mut res = left;
      res.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
      Some(res)
    }
    Some(false) => {
      let mut right = scanner.evaluate_expression(expr.right(ast));
      if left.could_have_side_effects() {
        right.set_side_effects(true)
      }
      right.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
      Some(right)
    }
    None => {
      let right = scanner.evaluate_expression(expr.right(ast));
      let right_bool = right.as_bool();
      if right_bool == Some(true) {
        let mut res =
          BasicEvaluatedExpression::with_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
        res.set_truthy();
        Some(res)
      } else if left.is_dependency() {
        if right_bool == Some(false) {
          left.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
          Some(left)
        } else if right.is_dependency() {
          let mut res = BasicEvaluatedExpression::with_range(
            expr.span(ast).real_lo(),
            expr.span(ast).real_hi(),
          );
          res.set_dependency(left.into_dependency().or(right.into_dependency()));
          Some(res)
        } else {
          None
        }
      } else {
        None
      }
    }
  }
}

#[inline(always)]
fn handle_logical_and<'parser>(
  mut left: BasicEvaluatedExpression<'parser>,
  expr: LogicalExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  let left_bool = left.as_bool();
  match left_bool {
    Some(true) => {
      let mut right = scanner.evaluate_expression(expr.right(ast));
      if left.could_have_side_effects() {
        right.set_side_effects(true)
      }
      right.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
      Some(right)
    }
    Some(false) => {
      let mut res = left;
      res.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
      Some(res)
    }
    None => {
      let right = scanner.evaluate_expression(expr.right(ast));
      let right_bool = right.as_bool();
      if right_bool == Some(false) {
        let mut res =
          BasicEvaluatedExpression::with_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
        res.set_falsy();
        Some(res)
      } else if left.is_dependency() {
        if right_bool == Some(true) {
          left.set_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());
          Some(left)
        } else if right.is_dependency() {
          let mut res = BasicEvaluatedExpression::with_range(
            expr.span(ast).real_lo(),
            expr.span(ast).real_hi(),
          );
          res.set_dependency(left.into_dependency().and(right.into_dependency()));
          Some(res)
        } else {
          None
        }
      } else {
        None
      }
    }
  }
}

#[inline(always)]
fn handle_add<'parser>(
  left: BasicEvaluatedExpression<'parser>,
  expr: BinaryExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  assert_eq!(expr.operator(ast), BinaryOperator::Add);
  let right = scanner.evaluate_expression(expr.right(ast));
  let outer_span = expr.span(ast);
  let mut res = BasicEvaluatedExpression::with_range(outer_span.real_lo(), outer_span.real_hi());
  let had_side_effects = left.could_have_side_effects() || right.could_have_side_effects();
  if left.is_string() {
    if right.is_string() {
      res.set_string(concat_string!(left.string(), right.string()));
    } else if right.is_number() {
      res.set_string(format!(
        "{}{}",
        left.string(),
        ryu_js::Buffer::new().format(right.number())
      ));
    } else if right.is_wrapped() {
      let WrappedData {
        prefix: right_prefix,
        prefix_parts: right_prefix_parts,
        postfix: right_postfix,
        postfix_parts: right_postfix_parts,
        mut inner_expressions,
      } = right.into_wrapped_data().expect("right should be wrapped");
      if right_prefix
        .as_deref()
        .is_some_and(BasicEvaluatedExpression::is_string)
      {
        let prefix = right_prefix.expect("checked some");
        let left_range = left.range();
        let mut left_prefix = BasicEvaluatedExpression::with_range(left_range.0, left_range.1);
        left_prefix.set_string(concat_string!(left.string(), prefix.string()));
        let mut prefix_parts = Vec::with_capacity(1 + right_prefix_parts.len().max(1));
        prefix_parts.push(left);
        prefix_parts.extend(WrappedData::into_affix_parts(*prefix, right_prefix_parts));
        res.set_wrapped_data(WrappedData {
          prefix: Some(Box::new(left_prefix)),
          prefix_parts,
          postfix: right_postfix,
          postfix_parts: right_postfix_parts,
          inner_expressions,
        });
      } else {
        if let Some(prefix) = right_prefix {
          let mut prefix_parts = WrappedData::into_affix_parts(*prefix, right_prefix_parts);
          prefix_parts.append(&mut inner_expressions);
          inner_expressions = prefix_parts;
        }
        res.set_wrapped_data(WrappedData {
          prefix: Some(Box::new(left)),
          prefix_parts: Vec::new(),
          postfix: right_postfix,
          postfix_parts: right_postfix_parts,
          inner_expressions,
        });
      }
    } else {
      res.set_wrapped(Some(left), None, vec![right])
    }
  } else if left.is_number() {
    if right.is_string() {
      res.set_string(format!(
        "{}{}",
        ryu_js::Buffer::new().format(left.number()),
        right.string()
      ));
    } else if right.is_number() {
      res.set_number(left.number() + right.number());
    } else {
      return None;
    }
  } else if left.is_bigint() {
    if let (Some(l), Some(r)) = (left.bigint(), right.bigint()) {
      res.set_bigint(l.clone() + r.clone());
      if had_side_effects {
        res.set_side_effects(true);
      }
      return Some(res);
    }
    return None;
  } else if left.is_wrapped() {
    let WrappedData {
      prefix: left_prefix,
      prefix_parts: left_prefix_parts,
      postfix: left_postfix,
      postfix_parts: left_postfix_parts,
      inner_expressions: mut left_inner_expressions,
    } = left.into_wrapped_data().expect("left should be wrapped");
    if left_postfix
      .as_deref()
      .is_some_and(BasicEvaluatedExpression::is_string)
      && (right.is_string() || right.is_number())
    {
      let postfix = left_postfix.expect("checked some");
      let postfix_range = postfix.range();
      let mut right_postfix =
        BasicEvaluatedExpression::with_range(postfix_range.0, postfix_range.1);
      if right.is_string() {
        right_postfix.set_string(concat_string!(postfix.string(), right.string()));
      } else {
        right_postfix.set_string(format!(
          "{}{}",
          postfix.string(),
          ryu_js::Buffer::new().format(right.number())
        ));
      }
      let mut postfix_parts = WrappedData::into_affix_parts(*postfix, left_postfix_parts);
      postfix_parts.push(right);
      res.set_wrapped_data(WrappedData {
        prefix: left_prefix,
        prefix_parts: left_prefix_parts,
        postfix: Some(Box::new(right_postfix)),
        postfix_parts,
        inner_expressions: left_inner_expressions,
      });
    } else if right.is_string() {
      WrappedData::push_affix_to_inner(
        left_postfix,
        left_postfix_parts,
        &mut left_inner_expressions,
      );
      res.set_wrapped_data(WrappedData {
        prefix: left_prefix,
        prefix_parts: left_prefix_parts,
        postfix: Some(Box::new(right)),
        postfix_parts: Vec::new(),
        inner_expressions: left_inner_expressions,
      });
    } else if right.is_number() {
      WrappedData::push_affix_to_inner(
        left_postfix,
        left_postfix_parts,
        &mut left_inner_expressions,
      );
      let range = right.range();
      let mut postfix = BasicEvaluatedExpression::with_range(range.0, range.1);
      postfix.set_string(ryu_js::Buffer::new().format(right.number()).to_owned());
      res.set_wrapped_data(WrappedData {
        prefix: left_prefix,
        prefix_parts: left_prefix_parts,
        postfix: Some(Box::new(postfix)),
        postfix_parts: Vec::new(),
        inner_expressions: left_inner_expressions,
      });
    } else if right.is_wrapped() {
      let WrappedData {
        prefix: right_prefix,
        prefix_parts: right_prefix_parts,
        postfix: right_postfix,
        postfix_parts: right_postfix_parts,
        inner_expressions: mut right_inner_expression,
      } = right.into_wrapped_data().expect("right should be wrapped");
      WrappedData::push_affix_to_inner(
        left_postfix,
        left_postfix_parts,
        &mut left_inner_expressions,
      );
      WrappedData::push_affix_to_inner(
        right_prefix,
        right_prefix_parts,
        &mut left_inner_expressions,
      );
      left_inner_expressions.append(&mut right_inner_expression);
      res.set_wrapped_data(WrappedData {
        prefix: left_prefix,
        prefix_parts: left_prefix_parts,
        postfix: right_postfix,
        postfix_parts: right_postfix_parts,
        inner_expressions: left_inner_expressions,
      });
    } else {
      WrappedData::push_affix_to_inner(
        left_postfix,
        left_postfix_parts,
        &mut left_inner_expressions,
      );
      left_inner_expressions.push(right);
      res.set_wrapped_data(WrappedData {
        prefix: left_prefix,
        prefix_parts: left_prefix_parts,
        postfix: None,
        postfix_parts: Vec::new(),
        inner_expressions: left_inner_expressions,
      });
    }
  } else if right.is_string() {
    res.set_wrapped(None, Some(right), vec![left]);
  } else if right.is_wrapped() {
    let WrappedData {
      prefix: right_prefix,
      prefix_parts: right_prefix_parts,
      postfix: right_postfix,
      postfix_parts: right_postfix_parts,
      inner_expressions: mut right_inner_expressions,
    } = right.into_wrapped_data().expect("right should be wrapped");
    let mut inner_expressions = vec![left];
    WrappedData::push_affix_to_inner(right_prefix, right_prefix_parts, &mut inner_expressions);
    inner_expressions.append(&mut right_inner_expressions);
    res.set_wrapped_data(WrappedData {
      prefix: None,
      prefix_parts: Vec::new(),
      postfix: right_postfix,
      postfix_parts: right_postfix_parts,
      inner_expressions,
    });
  } else {
    return None;
  }

  if had_side_effects {
    res.set_side_effects(true);
  }
  Some(res)
}

fn eval_js_pow(base: f64, exp: f64) -> Option<f64> {
  if exp.is_nan() || (base.abs() == 1.0 && exp.is_infinite()) {
    return Some(f64::NAN);
  }
  if exp == 0.0 {
    return Some(1.0);
  }
  if base.is_nan() {
    return Some(f64::NAN);
  }
  if !base.is_finite() || !exp.is_finite() || base == 0.0 || base.abs() == 1.0 {
    return Some(base.powf(exp));
  }
  if base < 0.0 && exp.fract() != 0.0 {
    return Some(f64::NAN);
  }
  if base.fract() == 0.0 && exp > 0.0 && exp.fract() == 0.0 && exp <= 53.0 {
    let value = base.powi(exp as i32);
    if value.abs() <= 9_007_199_254_740_991.0 {
      return Some(value);
    }
  }
  None
}

#[inline(always)]
pub fn handle_const_operation<'parser>(
  left: BasicEvaluatedExpression<'parser>,
  expr: BinaryExpression,
  scanner: &mut JavascriptParser<'parser>,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  if !left.is_compile_time_value() {
    return None;
  }
  let right = scanner.evaluate_expression(expr.right(ast));
  if !right.is_compile_time_value() {
    return None;
  }

  let had_side_effects = left.could_have_side_effects() || right.could_have_side_effects();
  let mut res =
    BasicEvaluatedExpression::with_range(expr.span(ast).real_lo(), expr.span(ast).real_hi());

  match expr.operator(ast) {
    BinaryOperator::Subtract
    | BinaryOperator::Multiply
    | BinaryOperator::Divide
    | BinaryOperator::Modulo
    | BinaryOperator::Exponent => {
      if let Some(left_number) = left.as_number()
        && let Some(right_number) = right.as_number()
      {
        res.set_number(match expr.operator(ast) {
          BinaryOperator::Subtract => left_number - right_number,
          BinaryOperator::Multiply => left_number * right_number,
          BinaryOperator::Divide => left_number / right_number,
          BinaryOperator::Modulo => left_number % right_number,
          BinaryOperator::Exponent => eval_js_pow(left_number, right_number)?,
          _ => unreachable!(),
        });
        if had_side_effects {
          res.set_side_effects(true);
        }
        Some(res)
      } else {
        None
      }
    }
    BinaryOperator::LeftShift | BinaryOperator::RightShift | BinaryOperator::UnsignedRightShift => {
      if let Some(left_int) = left.as_int() {
        let right_int = right.as_int()?;
        let shift_bits = (right_int as u32) & 31;
        let result = match expr.operator(ast) {
          BinaryOperator::LeftShift => (left_int << shift_bits) as f64,
          BinaryOperator::RightShift => (left_int >> shift_bits) as f64,
          BinaryOperator::UnsignedRightShift => (left_int as u32).wrapping_shr(shift_bits) as f64,
          _ => unreachable!(),
        };
        res.set_number(result);
        if had_side_effects {
          res.set_side_effects(true);
        }
        Some(res)
      } else {
        None
      }
    }
    BinaryOperator::BitwiseAnd | BinaryOperator::BitwiseXor | BinaryOperator::BitwiseOr => {
      if let Some(left_number) = left.as_int()
        && let Some(right_number) = right.as_int()
      {
        res.set_number(match expr.operator(ast) {
          BinaryOperator::BitwiseAnd => left_number & right_number,
          BinaryOperator::BitwiseXor => left_number ^ right_number,
          BinaryOperator::BitwiseOr => left_number | right_number,
          _ => unreachable!(),
        } as f64);
        if had_side_effects {
          res.set_side_effects(true);
        }
        Some(res)
      } else {
        None
      }
    }
    BinaryOperator::LessThan
    | BinaryOperator::GreaterThan
    | BinaryOperator::LessThanOrEqual
    | BinaryOperator::GreaterThanOrEqual => {
      if left.is_string() && right.is_string() {
        let ord = left
          .string()
          .encode_utf16()
          .cmp(right.string().encode_utf16());
        res.set_bool(match expr.operator(ast) {
          BinaryOperator::LessThan => ord.is_lt(),
          BinaryOperator::LessThanOrEqual => ord.is_le(),
          BinaryOperator::GreaterThan => ord.is_gt(),
          BinaryOperator::GreaterThanOrEqual => ord.is_ge(),
          _ => unreachable!(),
        });
        if had_side_effects {
          res.set_side_effects(true);
        }
        Some(res)
      } else if let Some(left_number) = left.as_number()
        && let Some(right_number) = right.as_number()
      {
        res.set_bool(match expr.operator(ast) {
          BinaryOperator::LessThan => left_number < right_number,
          BinaryOperator::LessThanOrEqual => left_number <= right_number,
          BinaryOperator::GreaterThan => left_number > right_number,
          BinaryOperator::GreaterThanOrEqual => left_number >= right_number,
          _ => unreachable!(),
        });
        if had_side_effects {
          res.set_side_effects(true);
        }
        Some(res)
      } else {
        None
      }
    }
    _ => None,
  }
}

pub fn eval_binary_expression<'parser>(
  scanner: &mut JavascriptParser<'parser>,
  expr: BinaryExpression,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  let mut stack: SmallVec<[_; 4]> = smallvec![expr];
  let mut left_expression = expr.left(ast);
  while let Some(bin) = left_expression.as_binary_expression(ast) {
    stack.push(bin);
    left_expression = bin.left(ast);
  }
  let mut evaluated = None;
  while let Some(expr) = stack.pop() {
    let left = evaluated.unwrap_or_else(|| scanner.evaluate_expression(expr.left(ast)));
    let drive = scanner.plugin_drive();
    evaluated = drive
      .evaluate_binary_expression(scanner, expr, &left)
      .or_else(|| match expr.operator(ast) {
        BinaryOperator::Equal => handle_abstract_equality_comparison(true, left, expr, scanner),
        BinaryOperator::NotEqual => handle_abstract_equality_comparison(false, left, expr, scanner),
        BinaryOperator::StrictEqual => handle_strict_equality_comparison(true, left, expr, scanner),
        BinaryOperator::StrictNotEqual => {
          handle_strict_equality_comparison(false, left, expr, scanner)
        }
        BinaryOperator::Add => handle_add(left, expr, scanner),
        _ => handle_const_operation(left, expr, scanner),
      })
      .or_else(|| {
        Some(BasicEvaluatedExpression::with_range(
          expr.span(ast).real_lo(),
          expr.span(ast).real_hi(),
        ))
      });
  }
  evaluated
}

pub fn eval_logical_expression<'parser>(
  scanner: &mut JavascriptParser<'parser>,
  expr: LogicalExpression,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = scanner.ast.ast;
  let mut stack: SmallVec<[_; 4]> = smallvec![expr];
  let mut left_expression = expr.left(ast);
  while let Some(logical) = left_expression.as_logical_expression(ast) {
    stack.push(logical);
    left_expression = logical.left(ast);
  }
  let mut evaluated = None;
  while let Some(expr) = stack.pop() {
    let left = evaluated.unwrap_or_else(|| scanner.evaluate_expression(expr.left(ast)));
    evaluated = match expr.operator(ast) {
      LogicalOperator::And => handle_logical_and(left, expr, scanner),
      LogicalOperator::Or => handle_logical_or(left, expr, scanner),
      LogicalOperator::NullishCoalescing => handle_nullish_coalescing(left, expr, scanner),
    }
    .or_else(|| {
      Some(BasicEvaluatedExpression::with_range(
        expr.span(ast).real_lo(),
        expr.span(ast).real_hi(),
      ))
    });
  }
  evaluated
}
