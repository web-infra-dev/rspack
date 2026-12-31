use std::borrow::Cow;

use itertools::Itertools;
use rspack_core::parse_resource;
use rspack_error::{Diagnostic, Severity};
use rspack_util::{concat_string, json_stringify_str, quote_meta};

use super::{JavascriptParser, create_traceable_error};
use crate::utils::eval::{BasicEvaluatedExpression, TemplateStringKind};

fn walk_evaluated_expression(evaluated: &BasicEvaluatedExpression, parser: &mut JavascriptParser) {
  debug_assert!(
    evaluated.expression_ast().is_none(),
    "context dependency should not walk synthetic AST expressions"
  );
  let Some(expression) = evaluated.expression() else {
    return;
  };
  parser.walk_expression_in_ast(expression, evaluated.expression_ast());
}

// Match webpack by walking only the dynamic parts retained by evaluation. SWC
// Next expression handles carry their owning flat AST through `BasicEvaluatedExpression`.
pub fn create_context_dependency(
  param: &BasicEvaluatedExpression,
  parser: &mut JavascriptParser,
) -> ContextModuleScanResult {
  let create_warning = |parser: &JavascriptParser, message: &str, help: &str| {
    let mut diagnostic = Diagnostic::from(create_traceable_error(
      "Dynamic module path".into(),
      message.into(),
      parser.source.to_string(),
      param.range().into(),
    ));
    diagnostic.severity = Severity::Warning;
    diagnostic.help = Some(help.into());
    diagnostic.module_identifier = Some(*parser.module_identifier);
    diagnostic
  };
  let wrapped_warning = |parser: &JavascriptParser| {
    (parser.javascript_options.wrapped_context_critical == Some(true)).then(|| {
      create_warning(
        parser,
        "Rspack may bundle multiple modules that match this path pattern.",
        "If you only need a few modules, specify each one with a literal path.",
      )
    })
  };
  let wrapped_context_reg_exp = parser
    .javascript_options
    .wrapped_context_reg_exp
    .as_ref()
    .expect("should have wrapped_context_reg_exp")
    .source();

  if param.is_template_string() {
    let mut quasis = param.quasis();
    let Some(prefix) = quasis.next() else {
      unreachable!("the len of quasis should be great than 0")
    };
    // SAFETY: the type of `quasis` must be string
    let prefix_raw = prefix.string();
    let postfix_raw = if let Some(postfix) = quasis.next_back() {
      Cow::Borrowed(postfix.string())
    } else {
      Cow::Owned(String::new())
    };

    let (context, prefix) = split_context_from_prefix(prefix_raw.to_owned());
    let parsed = parse_resource(&postfix_raw);
    let postfix = parsed.path.into_string();
    let query = parsed.query.unwrap_or_default();
    let fragment = parsed.fragment.unwrap_or_default();

    // When there are more than two quasis, the generated RegExp can be more precise
    // We join the quasis with the expression regexp
    let inner_quasis = quasis
      .map(|q| quote_meta(q.string()) + wrapped_context_reg_exp)
      .join("");

    let reg = format!(
      "^{}{}{}{}$",
      quote_meta(&prefix),
      wrapped_context_reg_exp,
      inner_quasis,
      quote_meta(&postfix)
    );

    let mut replaces = Vec::new();
    let parts = param.parts();
    for (i, part) in parts.iter().enumerate() {
      if i % 2 == 0 {
        if i == 0 {
          let value = format!(
            "{}{prefix}",
            match param.template_string_kind() {
              TemplateStringKind::Cooked => "`",
              TemplateStringKind::Raw => "String.raw`",
            }
          );
          replaces.push((value, param.range().0, part.range().1));
        } else if i == parts.len() - 1 {
          let value = format!("{postfix}`");
          replaces.push((value, part.range().0, param.range().1));
        } else {
          let value = match param.template_string_kind() {
            TemplateStringKind::Cooked => json_stringify_str(part.string())
              .trim_matches('"')
              .to_owned(),
            TemplateStringKind::Raw => part.string().to_owned(),
          };
          let range = part.range();
          replaces.push((value, range.0, range.1));
        }
      } else {
        walk_evaluated_expression(part, parser);
      }
    }

    let critical = wrapped_warning(parser);

    ContextModuleScanResult {
      context,
      reg,
      query,
      fragment,
      replaces,
      critical,
    }
  } else if param.is_wrapped()
    && let prefix_is_string = param
      .prefix()
      .map(|prefix| prefix.is_string())
      .unwrap_or_default()
    && let postfix_is_string = param
      .postfix()
      .map(|postfix| postfix.is_string())
      .unwrap_or_default()
    && (prefix_is_string || postfix_is_string)
  {
    let prefix_raw = if prefix_is_string {
      Cow::Borrowed(param.prefix().expect("must exist").string())
    } else {
      Cow::Owned(String::new())
    };
    let postfix_raw = if postfix_is_string {
      Cow::Borrowed(param.postfix().expect("must exist").string())
    } else {
      Cow::Owned(String::new())
    };

    let (context, prefix) = split_context_from_prefix(prefix_raw.to_string());
    let parsed = parse_resource(&postfix_raw);
    let postfix = parsed.path.into_string();
    let query = parsed.query.unwrap_or_default();
    let fragment = parsed.fragment.unwrap_or_default();

    let reg = format!(
      "^{}{wrapped_context_reg_exp}{}$",
      quote_meta(&prefix),
      quote_meta(&postfix)
    );

    let mut replaces = Vec::new();
    if prefix_is_string {
      for (i, prefix_range) in param.prefix_ranges().into_iter().enumerate() {
        let value = if i == 0 {
          json_stringify_str(&prefix)
        } else {
          "\"\"".to_owned()
        };
        replaces.push((value, prefix_range.0, prefix_range.1));
      }
    }
    if postfix_is_string {
      for (i, postfix_range) in param.postfix_ranges().into_iter().enumerate() {
        let value = if i == 0 {
          json_stringify_str(&postfix)
        } else {
          "\"\"".to_owned()
        };
        replaces.push((value, postfix_range.0, postfix_range.1));
      }
    }

    let critical = wrapped_warning(parser);

    if let Some(inner_expressions) = param.wrapped_inner_expressions() {
      for part in inner_expressions {
        walk_evaluated_expression(part, parser);
      }
    }

    ContextModuleScanResult {
      context,
      reg,
      query,
      fragment,
      replaces,
      critical,
    }
  } else {
    let critical = (parser.javascript_options.expr_context_critical == Some(true))
      .then(|| create_warning(
        parser,
        "Rspack cannot determine which modules to bundle because the path is unknown at build time.",
        "To bundle local modules, use a literal path or a pattern such as `./locales/${name}.js`.",
      ));

    walk_evaluated_expression(param, parser);

    ContextModuleScanResult {
      context: String::from("."),
      reg: String::new(),
      query: String::new(),
      fragment: String::new(),
      replaces: Vec::new(),
      critical,
    }
  }
}

#[derive(Debug)]
pub struct ContextModuleScanResult {
  pub context: String,
  pub reg: String,
  pub query: String,
  pub fragment: String,
  pub replaces: Vec<(String, u32, u32)>,
  pub critical: Option<Diagnostic>,
}

impl ContextModuleScanResult {
  pub fn request(&self) -> String {
    concat_string!(self.context, self.query, self.fragment)
  }
}

pub(super) fn split_context_from_prefix(prefix: String) -> (String, String) {
  if let Some(idx) = prefix.rfind('/') {
    (prefix[..idx].to_string(), format!(".{}", &prefix[idx..]))
  } else {
    (".".to_string(), prefix)
  }
}
