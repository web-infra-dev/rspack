use std::{
  borrow::Cow,
  sync::{Arc, LazyLock},
};

use itertools::Itertools as _;
use regex::Regex;
use rspack_error::Diagnostic;
use rspack_util::concat_string;
use rustc_hash::FxHashMap;
use serde_json::{Map, Value, json};
use swc_next_ecma_ast::Span;

use super::{
  ConflictingValuesError, DefineValue,
  utils::{add_const_dependency, code_to_string},
};
use crate::{
  utils::eval::{BasicEvaluatedExpression, eval_source_with_warning},
  visitors::JavascriptParser,
};

static TYPEOF_OPERATOR_REGEXP: LazyLock<Regex> =
  LazyLock::new(|| Regex::new("^typeof\\s+").expect("should init `TYPEOF_OPERATOR_REGEXP`"));

type OnEvaluateTypeof = dyn for<'p> Fn(
    &DefineRecord,
    &mut JavascriptParser<'p>,
    u32, /* start */
    u32, /* end */
  ) -> Option<BasicEvaluatedExpression<'p>>
  + Send
  + Sync;

type OnExpression = dyn Fn(
    &DefineRecord,
    &mut JavascriptParser,
    Span,
    u32,  /* replace start */
    u32,  /* replace end */
    &str, /* for name */
  ) -> Option<bool>
  + Send
  + Sync;

type OnTypeof = dyn Fn(&DefineRecord, &mut JavascriptParser, u32 /* start */, u32 /* end */) -> Option<bool>
  + Send
  + Sync;

pub struct DefineRecord {
  name: Arc<str>,
  code: Value,
  pub on_evaluate_typeof: Option<Box<OnEvaluateTypeof>>,
  pub on_expression: Option<Box<OnExpression>>,
  pub on_typeof: Option<Box<OnTypeof>>,
}

impl std::fmt::Debug for DefineRecord {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    macro_rules! debug_fn_field {
      ($field:expr) => {{
        if $field.is_some() {
          &"Some(..)"
        } else {
          &"None"
        }
      }};
    }
    f.debug_struct("DefineRecord")
      .field("name", &self.name)
      .field("code", &self.code)
      .field(
        "on_evaluate_typeof",
        debug_fn_field!(self.on_evaluate_typeof),
      )
      .field("on_expression", debug_fn_field!(self.on_expression))
      .field("on_typeof", debug_fn_field!(self.on_typeof))
      .finish_non_exhaustive()
  }
}

impl DefineRecord {
  fn from_code(name: Arc<str>, code: Value) -> DefineRecord {
    Self {
      name,
      code,
      on_evaluate_typeof: None,
      on_expression: None,
      on_typeof: None,
    }
  }

  pub(super) fn evaluate<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    wrap_typeof: bool,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    let code = code_to_string(&self.code, None, None);
    let source = if wrap_typeof {
      Cow::Owned(concat_string!("typeof (", code, ")"))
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
    if evaluated.is_template_string()
      && !evaluated.could_have_side_effects()
      && let Some(value) = evaluated.as_string()
    {
      evaluated.set_string(value);
    } else if evaluated.is_array()
      && !evaluated.could_have_side_effects()
      && let Some(items) = evaluated
        .items()
        .iter()
        .map(|item| {
          if item.is_null() || item.is_undefined() {
            Some(String::new())
          } else {
            item.as_string()
          }
        })
        .collect::<Option<Vec<String>>>()
    {
      evaluated.set_array(items);
    } else if evaluated.is_wrapped()
      || evaluated.is_template_string()
      || evaluated.is_conditional()
      || evaluated.is_array()
    {
      // Composite evaluated expressions keep child ranges and AST handles from
      // the synthetic DefinePlugin snippet rather than the host module source.
      return None;
    }
    evaluated.strip_member_path();
    evaluated.set_range(start, end);
    Some(evaluated)
  }

  fn with_on_evaluate_typeof(mut self, on_evaluate_typeof: Box<OnEvaluateTypeof>) -> Self {
    self.on_evaluate_typeof = Some(on_evaluate_typeof);
    self
  }

  fn with_on_expression(mut self, on_expression: Box<OnExpression>) -> Self {
    self.on_expression = Some(on_expression);
    self
  }

  fn with_on_typeof(mut self, on_typeof: Box<OnTypeof>) -> Self {
    self.on_typeof = Some(on_typeof);
    self
  }
}

#[derive(Default)]
pub struct ObjectDefineRecord {
  object: Value,
  pub on_evaluate_identifier: Option<Box<OnObjectEvaluateIdentifier>>,
  pub on_expression: Option<Box<OnObjectExpression>>,
}

impl std::fmt::Debug for ObjectDefineRecord {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ObjectDefineRecord")
      .field("object", &self.object)
      .finish_non_exhaustive()
  }
}

type OnObjectEvaluateIdentifier = dyn for<'p> Fn(
    &ObjectDefineRecord,
    &mut JavascriptParser<'p>,
    &str, /* Ident */
    u32,  /* start */
    u32,  /* end */
  ) -> Option<BasicEvaluatedExpression<'p>>
  + Send
  + Sync;

type OnObjectExpression = dyn Fn(
    &ObjectDefineRecord,
    &mut JavascriptParser,
    Span,
    u32,  /* replace start */
    u32,  /* replace end */
    &str, /* for name */
  ) -> Option<bool>
  + Send
  + Sync;

impl ObjectDefineRecord {
  fn from_code(obj: Value) -> Self {
    assert!(matches!(obj, Value::Array(_) | Value::Object(_)));
    Self {
      object: obj,
      on_evaluate_identifier: None,
      on_expression: None,
    }
  }

  fn with_on_evaluate_identifier(
    mut self,
    on_evaluate_identifier: Box<OnObjectEvaluateIdentifier>,
  ) -> Self {
    self.on_evaluate_identifier = Some(on_evaluate_identifier);
    self
  }

  fn with_on_expression(mut self, on_expression: Box<OnObjectExpression>) -> Self {
    self.on_expression = Some(on_expression);
    self
  }
}

#[derive(Debug, Default)]
pub struct WalkData {
  pub tiling_definitions: FxHashMap<String, String>,
  pub diagnostics: Vec<Diagnostic>,
  pub can_rename: FxHashMap<Arc<str>, Option<Arc<str>>>,
  pub define_record: FxHashMap<Arc<str>, DefineRecord>,
  pub typeof_define_record: FxHashMap<Arc<str>, DefineRecord>,
  pub object_define_record: FxHashMap<Arc<str>, ObjectDefineRecord>,
}

impl WalkData {
  pub fn new(definitions: DefineValue) -> Self {
    let mut data = Self::default();
    data.setup_value_cache(definitions.iter(), "".into());
    data.setup_record(definitions);
    data
  }

  fn setup_value_cache<'d, 's>(
    &mut self,
    definitions: impl Iterator<Item = (&'d String, &'d Value)>,
    prefix: Cow<'s, str>,
  ) {
    definitions.for_each(|(key, value)| {
      let name = concat_string!(prefix, key);
      let value_str = value.to_string();
      if let Some(prev) = self.tiling_definitions.get(&name)
        && !prev.eq(&value_str)
      {
        self
          .diagnostics
          .push(ConflictingValuesError(name, prev.clone(), value_str).into_diagnostic());
      } else {
        self.tiling_definitions.insert(name, value_str);
      }
      if let Some(value) = value.as_object() {
        self.setup_value_cache(value.iter(), Cow::Owned(concat_string!(prefix, key, ".")))
      } else if let Some(value) = value.as_array() {
        let indexes = (0..value.len())
          .map(|index| {
            let mut index_buffer = rspack_util::itoa::Buffer::new();
            index_buffer.format(index).to_string()
          })
          .collect_vec();
        let iter = indexes.iter().zip(value.iter());
        self.setup_value_cache(iter, Cow::Owned(concat_string!(prefix, key, ".")))
      }
    });
  }

  fn setup_record(&mut self, definitions: DefineValue) {
    fn apply_define_key(prefix: &str, key: &str, walk_data: &mut WalkData) {
      let splitted: Vec<&str> = key.split('.').collect();
      if !splitted.is_empty() {
        let iter = (0..splitted.len() - 1).map(|i| {
          let full_key = Arc::<str>::from(concat_string!(prefix, splitted[0..i + 1].join(".")));
          let first_key = Some(Arc::<str>::from(splitted[0]));
          (full_key, first_key)
        });
        walk_data.can_rename.extend(iter)
      }
    }

    fn apply_define(name: Arc<str>, code: Value, walk_data: &mut WalkData) {
      let typeof_prefix = TYPEOF_OPERATOR_REGEXP.find(&name);
      let is_typeof = typeof_prefix.is_some();
      let key =
        typeof_prefix.map_or_else(|| name.clone(), |prefix| Arc::from(&name[prefix.end()..]));
      let mut define_record = DefineRecord::from_code(name, code);
      if !is_typeof {
        walk_data.can_rename.insert(key.clone(), None);
        define_record = define_record.with_on_expression(Box::new(
          move |record, parser, span, start, end, for_name| {
            let code = code_to_string(
              &record.code,
              Some(!parser.is_asi_position(span.start)),
              None,
            );
            add_const_dependency(parser, code, for_name, start, end);

            Some(true)
          },
        ));
      }

      define_record = define_record
        .with_on_evaluate_typeof(Box::new(move |record, parser, start, end| {
          record.evaluate(parser, !is_typeof, start, end)
        }))
        .with_on_typeof(Box::new(move |record, parser, start, end| {
          record
            .evaluate(parser, !is_typeof, start, end)
            .and_then(|evaluated| {
              if !evaluated.is_string() {
                return None;
              }
              debug_assert!(!parser.in_short_hand);
              add_const_dependency(
                parser,
                Cow::Owned(format!("{}", json!(evaluated.string()))),
                "",
                start,
                end,
              );
              Some(true)
            })
        }));

      if is_typeof {
        walk_data.typeof_define_record.insert(key, define_record);
      } else {
        walk_data.define_record.insert(key, define_record);
      }
    }

    fn object_evaluate_identifier<'p>(start: u32, end: u32) -> BasicEvaluatedExpression<'p> {
      let mut evaluated = BasicEvaluatedExpression::new();
      evaluated.set_truthy();
      evaluated.set_side_effects(false);
      evaluated.set_range(start, end);
      evaluated
    }

    fn apply_array_define(key: Arc<str>, obj: Value, walk_data: &mut WalkData) {
      walk_data.can_rename.insert(key.clone(), None);
      let define_record = ObjectDefineRecord::from_code(obj)
        .with_on_evaluate_identifier(Box::new(move |_, _, _, start, end| {
          Some(object_evaluate_identifier(start, end))
        }))
        .with_on_expression(Box::new(
          move |record, parser, span, start, end, for_name| {
            let code = code_to_string(
              &record.object,
              Some(!parser.is_asi_position(span.start)),
              None,
            );
            add_const_dependency(parser, code, for_name, start, end);
            Some(true)
          },
        ));
      walk_data.object_define_record.insert(key, define_record);
    }

    fn apply_object_define(key: Arc<str>, obj: Value, walk_data: &mut WalkData) {
      walk_data.can_rename.insert(key.clone(), None);
      let define_record = ObjectDefineRecord::from_code(obj)
        .with_on_evaluate_identifier(Box::new(move |_, _, _, start, end| {
          Some(object_evaluate_identifier(start, end))
        }))
        .with_on_expression(Box::new(
          move |record, parser, span, start, end, for_name| {
            let code = code_to_string(
              &record.object,
              Some(!parser.is_asi_position(span.start)),
              parser.destructuring_assignment_properties.get(&span),
            );
            add_const_dependency(parser, code, for_name, start, end);
            Some(true)
          },
        ));
      walk_data.object_define_record.insert(key, define_record);
    }

    fn walk_code(code: Cow<'_, Value>, prefix: &str, key: &str, walk_data: &mut WalkData) {
      let name: Arc<str> = if prefix.is_empty() {
        key.into()
      } else {
        concat_string!(prefix, key).into()
      };
      // Nested values also belong to the parent record, so only borrow them while walking.
      match code.as_ref() {
        Value::Array(array) => {
          let prefix = concat_string!(name, ".");
          let mut index = rspack_util::itoa::Buffer::new();
          for (i, value) in array.iter().enumerate() {
            walk_code(Cow::Borrowed(value), &prefix, index.format(i), walk_data);
          }
          apply_array_define(name, code.into_owned(), walk_data);
        }
        Value::Object(obj) => {
          let prefix = concat_string!(name, ".");
          for (key, value) in obj {
            walk_code(Cow::Borrowed(value), &prefix, key, walk_data);
          }
          apply_object_define(name, code.into_owned(), walk_data);
        }
        _ => {
          apply_define_key(prefix, key, walk_data);
          apply_define(name, code.into_owned(), walk_data);
        }
      }
    }

    let object: Map<String, Value> = definitions.into_iter().collect();
    for (key, value) in object {
      walk_code(Cow::Owned(value), "", &key, self);
    }
  }
}
