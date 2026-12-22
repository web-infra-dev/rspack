use serde_json::Value;

use crate::dojang::DojangOptions;

#[derive(PartialEq, Debug, Clone)]
pub enum Op {
  Not,          // !
  Or,           // ||
  And,          // &&
  ParenOpen,    // (
  ParenClose,   // )
  BracketOpen,  // [
  BracketClose, // ]
  Equal,        // ==
  NotEqual,     // !=
  Less,         // <
  LessEq,       // <=
  Greater,      // >
  GreaterEq,    // >=,
  Assign,       // =
  Plus,         // +
  Minus,        // -
  Multiply,     // *
  Divide,       // /
  Comma,        // ,
  Dot,          // .
  Operand(Operand),
}

#[derive(PartialEq, Debug, Clone)]
pub enum Keyword {
  In,
  Continue,
  Break,
}

#[derive(PartialEq, Debug, Clone)]
pub enum Operand {
  Value(Value),
  Array(Vec<Operand>),
  Object(Object),
  Keyword(Keyword),
  Function(String),
}

// Name that will be found in the execution context.
#[derive(PartialEq, Debug, Clone)]
pub struct Object {
  pub name: String,
}

#[derive(PartialEq, Debug)]
pub struct Tokens {
  pub ops: Vec<Op>,
}

#[derive(PartialEq, Debug)]
pub enum Action<T> {
  Show(Show<T>),
  If(T),    // If condition
  While(T), // Loop condition
  For(T),   // For condition
  Else(),   // Else
  End(),    // Closing }
  Do(T),
}

impl Action<Tokens> {
  pub fn add_op(&mut self, op: Op) {
    match self {
      Action::Show(show) => match show {
        Show::ExprEscaped(e) => e.ops.push(op),
        Show::ExprUnescaped(e) => e.ops.push(op),
        _ => panic!("Cannot add op to Show; op {op:?}"),
      },
      Action::If(expr) => {
        expr.ops.push(op);
      }
      Action::While(expr) => {
        expr.ops.push(op);
      }
      Action::For(expr) => {
        expr.ops.push(op);
      }
      Action::Do(expr) => {
        expr.ops.push(op);
      }
      _ => panic!("Cannot add op to {self:?}; op {op:?}"),
    }
  }
}

#[derive(PartialEq, Debug)]
pub enum Show<T> {
  Html { start: usize, end: usize }, // [start, end) of the original template.
  ExprEscaped(T),
  ExprUnescaped(T),
}

#[derive(PartialEq, Debug)]
pub struct Parser {
  pub parse_tree: Vec<Action<Tokens>>,
}

impl Parser {
  pub fn parse(template: &str) -> Result<Self, String> {
    let options = DojangOptions::default();
    Parser::parse_with_options(template, &options)
  }
  pub fn parse_with_options(mut template: &str, options: &DojangOptions) -> Result<Self, String> {
    let mut parse_tree = Vec::with_capacity((template.len() / 64).clamp(4, 64));
    let escape = options.escape.as_str();
    let unescape = options.unescape.as_str();
    let escape_byte = (escape.len() == 1).then(|| escape.as_bytes()[0]);
    let unescape_byte = (unescape.len() == 1).then(|| unescape.as_bytes()[0]);

    let mut index_offset = 0;
    while !template.is_empty() {
      match template.find("<%") {
        Some(tag_start) => {
          let before_tag = &template[..tag_start];
          if !before_tag.is_empty() {
            parse_tree.push(Action::Show(Show::Html {
              start: index_offset,
              end: index_offset + tag_start,
            }));
          }

          let after_tag = &template[tag_start + 2..];
          index_offset += tag_start + 2;

          match after_tag.find("%>") {
            Some(tag_end) => {
              let first_byte = after_tag.as_bytes().first().copied();
              let tag_to_parse = if first_byte == escape_byte && first_byte.is_some() {
                parse_tree.push(Action::Show(Show::ExprEscaped(Tokens { ops: Vec::new() })));
                &after_tag[1..tag_end]
              } else if first_byte == unescape_byte && first_byte.is_some() {
                parse_tree.push(Action::Show(Show::ExprUnescaped(Tokens {
                  ops: Vec::new(),
                })));
                &after_tag[1..tag_end]
              } else {
                match first_byte {
                  Some(b'#') => {
                    // Ignore the comment.
                    template = &after_tag[tag_end + 2..];
                    index_offset += tag_end + 2;
                    continue;
                  }
                  Some(b'%') => {
                    // Show '%'.
                    parse_tree.push(Action::Show(Show::Html {
                      start: tag_start + 2,
                      end: tag_start + 3,
                    }));

                    template = &after_tag[tag_end + 2..];
                    index_offset += tag_end + 2;
                    continue;
                  }
                  _ => {
                    parse_tree.push(Action::Do(Tokens { ops: Vec::new() }));
                    &after_tag[..tag_end]
                  }
                }
              };

              Parser::parse_tag(tag_to_parse, &mut parse_tree)?;
              template = &after_tag[tag_end + 2..];
              index_offset += tag_end + 2;
            }
            _ => {
              return Err("Unmatched %> tag found".to_string());
            }
          }
        }
        _ => {
          parse_tree.push(Action::Show(Show::Html {
            start: index_offset,
            end: index_offset + template.len(),
          }));
          break;
        }
      }
    }

    Ok(Parser { parse_tree })
  }

  fn parse_tag(template: &str, parse_tree: &mut Vec<Action<Tokens>>) -> Result<(), String> {
    let mut current = 0;
    let mut token_begin = 0;
    let mut legacy_quotes = None;
    let bytes = template.as_bytes();
    let len = bytes.len();

    while current < len {
      let byte = bytes[current];

      // Check string literal.
      if byte == b'"' || byte == b'\'' {
        let legacy =
          *legacy_quotes.get_or_insert_with(|| Self::needs_legacy_quotes(&template[current..]));
        let end = Self::string_literal_end(template, current, legacy).ok_or_else(|| {
          let quote = char::from(byte);
          format!("template '{template}' does not have terminated {quote} for string.")
        })?;
        parse_tree
          .last_mut()
          .unwrap()
          .add_op(Op::Operand(Operand::Value(Value::from(
            &template[current + 1..end],
          ))));
        current = end + 1;
        token_begin = current;
        continue;
      }

      // Handle Operators.
      if matches!(
        byte,
        b'&'
          | b'|'
          | b'('
          | b')'
          | b'!'
          | b'='
          | b'<'
          | b'>'
          | b'+'
          | b'-'
          | b'*'
          | b'/'
          | b','
          | b'['
          | b']'
          | b'.'
      ) {
        if token_begin != current {
          Parser::handle_operand(&template[token_begin..current], parse_tree);
        }

        current = Parser::handle_operator(template, current, parse_tree.last_mut().unwrap())?;
        token_begin = current;
        continue;
      }

      match byte {
        b' ' => {
          if token_begin != current {
            Parser::handle_token(&template[token_begin..current], parse_tree);
          }
          token_begin = current + 1;
        }
        b'{' => {
          if token_begin != current {
            Parser::handle_token(&template[token_begin..current], parse_tree);
          }
          parse_tree.push(Action::Do(Tokens { ops: Vec::new() }));
          token_begin = current + 1;
        }
        b'}' => {
          if token_begin != current {
            Parser::handle_token(&template[token_begin..current], parse_tree);
          }
          parse_tree.push(Action::End());
          token_begin = current + 1;
        }
        b';' => {
          if token_begin != current {
            Parser::handle_token(&template[token_begin..current], parse_tree);
          }
          match parse_tree.pop().unwrap() {
            Action::Do(expr) => {
              parse_tree.push(Action::Do(expr));
              parse_tree.push(Action::Do(Tokens { ops: Vec::new() }));
            }
            Action::Show(show) => match show {
              Show::Html { start: _, end: _ } => {
                panic!("Show should not contain html");
              }
              Show::ExprUnescaped(expr) => {
                // For <%= ... %> tags, only the last expression will be shown.
                // In other words, <%= a; b %> is identical to <%= b %>
                parse_tree.push(Action::Do(expr));
                parse_tree.push(Action::Show(Show::ExprUnescaped(Tokens {
                  ops: Vec::new(),
                })))
              }
              Show::ExprEscaped(expr) => {
                parse_tree.push(Action::Do(expr));
                parse_tree.push(Action::Show(Show::ExprEscaped(Tokens { ops: Vec::new() })))
              }
            },
            _ => return Err(format!("Invalid position of ; at {template}")),
          }
          token_begin = current + 1;
        }
        _ => {}
      }

      current += 1;
    }

    if token_begin < len {
      Parser::handle_token(&template[token_begin..len], parse_tree);
    }
    Ok(())
  }

  // Prefer ordinary quote boundaries whenever they produce complete literals.
  // Check this once per tag: a legacy lookahead can cross either kind of
  // quote, including a quote that actually starts a separate string.
  fn needs_legacy_quotes(mut tag: &str) -> bool {
    if !tag.contains('\\') || tag.is_ascii() {
      return false;
    }
    while let Some(start) = tag.find(['"', '\'']) {
      let Some(end) = Self::string_literal_end(tag, start, false) else {
        return true;
      };
      tag = &tag[end + 1..];
    }
    false
  }

  fn string_literal_end(template: &str, start: usize, legacy: bool) -> Option<usize> {
    let bytes = template.as_bytes();
    let starting_quote = char::from(bytes[start]);
    assert!(starting_quote == '"' || starting_quote == '\'');
    let mut string_literal_end = None;
    let mut segment_start = start + 1;
    for (offset, _) in template[start + 1..].match_indices(starting_quote) {
      let quote_pos = start + 1 + offset;
      let segment = &template[segment_start..quote_pos];
      let remaining = &template[segment_start..];
      segment_start = quote_pos + 1;
      // The old parser used the segment's last byte index as a character
      // index. The segments are disjoint, so the total lookahead is linear.
      if legacy
        && !segment.is_ascii()
        && let Some(c) = remaining.chars().nth(segment.len() - 1)
      {
        if c == '\\' {
          continue;
        }
        return Some(quote_pos);
      }

      // In Dojang, any backslash escapes an interior quote, even in "x\\"y".
      if bytes[quote_pos - 1] != b'\\' {
        return Some(quote_pos);
      }

      // Only use this fallback if there is no later quote. The old parser used
      // the last byte index of this segment as a character index. For "café\"
      // that index points to the closing quote itself, so it was accepted.
      let backslashes = segment
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'\\')
        .count();
      let can_close = backslashes.is_multiple_of(2) || segment.len() - 1 == segment.chars().count();
      string_literal_end = can_close.then_some(quote_pos);
    }
    string_literal_end
  }

  fn handle_operator(
    template: &str,
    start: usize,
    action: &mut Action<Tokens>,
  ) -> Result<usize, String> {
    let bytes = template.as_bytes();
    if start + 1 < bytes.len() {
      let op = match (bytes[start], bytes[start + 1]) {
        (b'&', b'&') => Some(Op::And),
        (b'|', b'|') => Some(Op::Or),
        (b'=', b'=') => Some(Op::Equal),
        (b'!', b'=') => Some(Op::NotEqual),
        (b'<', b'=') => Some(Op::LessEq),
        (b'>', b'=') => Some(Op::GreaterEq),
        _ => None,
      };
      if let Some(op) = op {
        action.add_op(op);
        return Ok(start + 2);
      }
    }

    // Check for the unary operators.
    match bytes[start] {
      b'!' => action.add_op(Op::Not),
      b'(' => action.add_op(Op::ParenOpen),
      b')' => action.add_op(Op::ParenClose),
      b'[' => action.add_op(Op::BracketOpen),
      b']' => action.add_op(Op::BracketClose),
      b'<' => action.add_op(Op::Less),
      b'>' => action.add_op(Op::Greater),
      b'=' => action.add_op(Op::Assign),
      b'+' => action.add_op(Op::Plus),
      b'-' => action.add_op(Op::Minus),
      b'*' => action.add_op(Op::Multiply),
      b'/' => action.add_op(Op::Divide),
      b',' => action.add_op(Op::Comma),
      b'.' => action.add_op(Op::Dot),
      byte => {
        return Err(format!(
          "Unknown operator at '{template}', unknown : {}",
          char::from(byte)
        ));
      }
    }

    Ok(start + 1)
  }

  fn handle_token(token: &str, parse_tree: &mut Vec<Action<Tokens>>) {
    match token {
      "if" => parse_tree.push(Action::If(Tokens { ops: Vec::new() })),
      "while" => parse_tree.push(Action::While(Tokens { ops: Vec::new() })),
      "for" => parse_tree.push(Action::For(Tokens { ops: Vec::new() })),
      "else" => parse_tree.push(Action::Else()),
      _ => Parser::handle_operand(token, parse_tree),
    }
  }

  fn handle_operand(mut operand: &str, parse_tree: &mut Vec<Action<Tokens>>) {
    if operand.is_empty() {
      return;
    }

    let bytes = operand.as_bytes();
    if bytes[0].is_ascii_whitespace()
      || bytes[bytes.len() - 1].is_ascii_whitespace()
      || !bytes[0].is_ascii()
      || !bytes[bytes.len() - 1].is_ascii()
    {
      operand = operand.trim();
      if operand.is_empty() {
        return;
      }
    }

    if let Action::End() = parse_tree.last().unwrap() {
      parse_tree.push(Action::Do(Tokens { ops: Vec::new() }));
    }

    let action = parse_tree.last_mut().unwrap();

    if operand.as_bytes()[0].is_ascii_digit() {
      if operand.as_bytes().contains(&b'.') {
        action.add_op(Op::Operand(Operand::Value(Value::from(
          operand.parse().unwrap_or(0.0),
        ))));
      } else {
        action.add_op(Op::Operand(Operand::Value(Value::from(
          operand.parse().unwrap_or(0),
        ))));
      }
    } else {
      match operand {
        "in" => {
          action.add_op(Op::Operand(Operand::Keyword(Keyword::In)));
        }
        "break" => {
          action.add_op(Op::Operand(Operand::Keyword(Keyword::Break)));
        }
        "continue" => {
          action.add_op(Op::Operand(Operand::Keyword(Keyword::Continue)));
        }
        _ => action.add_op(Op::Operand(Operand::Object(Object {
          name: operand.to_string(),
        }))),
      }
    }
  }
}

pub fn operator_num_operands(op: &Op) -> usize {
  match op {
    Op::Not => 1,
    _ => 2,
  }
}

pub fn get_nth_element_from_operand(operand: &Operand, index: usize) -> Option<Value> {
  match operand {
    Operand::Value(value) => {
      if value.is_array() {
        let arr = value.as_array().unwrap();
        if index >= arr.len() {
          return None;
        }

        return Some(arr[index].clone());
      } else if value.is_string() {
        let s = value.as_str().unwrap();
        if index >= s.len() {
          return None;
        }

        return Some(Value::from(s.chars().nth(index).unwrap().to_string()));
      }

      return None;
    }
    Operand::Array(arr) => {
      if index >= arr.len() {
        return None;
      }

      match &arr[index] {
        Operand::Value(value) => {
          return Some(value.clone());
        }
        _ => {
          return None;
        }
      }
    }
    _ => {}
  }

  None
}

pub fn convert_value_to_operand(value: Value) -> Operand {
  match value {
    Value::Object(obj) => Operand::Value(Value::Object(obj)),
    Value::Array(arr) => {
      let mut vec = Vec::new();
      for elem in arr {
        vec.push(Operand::Value(elem));
      }
      Operand::Array(vec)
    }
    v => Operand::Value(v),
  }
}

pub fn convert_operand_to_value(operand: Operand) -> Value {
  match operand {
    Operand::Value(v) => v,
    Operand::Array(arr) => {
      let mut vec = Vec::new();
      for elem in arr {
        vec.push(convert_operand_to_value(elem));
      }
      Value::from(vec)
    }
    _ => {
      panic!("Unable to convert object to value.")
    }
  }
}

#[test]
fn parse_simple_expr_with_binary() {
  let result = Parser::parse("<% some == 3 %>");

  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "some".to_string(),
        })),
        Op::Equal,
        Op::Operand(Operand::Value(Value::from(3))),
      ],
    })],
  };
  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_simple_expr_with_unary() {
  let result = Parser::parse("<% !some_value %>");

  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Not,
        Op::Operand(Operand::Object(Object {
          name: "some_value".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_complex_binary_and_unary() {
  let result = Parser::parse("<% (a + b * c - e / d) * f %>");

  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::ParenOpen,
        Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        })),
        Op::Plus,
        Op::Operand(Operand::Object(Object {
          name: "b".to_string(),
        })),
        Op::Multiply,
        Op::Operand(Operand::Object(Object {
          name: "c".to_string(),
        })),
        Op::Minus,
        Op::Operand(Operand::Object(Object {
          name: "e".to_string(),
        })),
        Op::Divide,
        Op::Operand(Operand::Object(Object {
          name: "d".to_string(),
        })),
        Op::ParenClose,
        Op::Multiply,
        Op::Operand(Operand::Object(Object {
          name: "f".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_simple_literal() {
  let result = Parser::parse(r#"<% some_value == "abc" %>"#);
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "some_value".to_string(),
        })),
        Op::Equal,
        Op::Operand(Operand::Value(Value::from("abc".to_string()))),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_simple_literal_single_quote() {
  let result = Parser::parse(r#"<% some_value == 'a"bc' %>"#);
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "some_value".to_string(),
        })),
        Op::Equal,
        Op::Operand(Operand::Value(Value::from("a\"bc".to_string()))),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}
#[test]
fn parse_literal_with_escape() {
  let result = Parser::parse(r#"<% some_value == "a\"bc" abc %>"#);
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "some_value".to_string(),
        })),
        Op::Equal,
        Op::Operand(Operand::Value(Value::from("a\\\"bc".to_string()))),
        Op::Operand(Operand::Object(Object {
          name: "abc".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_complex_expr() {
  let result = Parser::parse("<% !some_value && ((var1 != var2) || some <= val) %>");
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Not,
        Op::Operand(Operand::Object(Object {
          name: "some_value".to_string(),
        })),
        Op::And,
        Op::ParenOpen,
        Op::ParenOpen,
        Op::Operand(Operand::Object(Object {
          name: "var1".to_string(),
        })),
        Op::NotEqual,
        Op::Operand(Operand::Object(Object {
          name: "var2".to_string(),
        })),
        Op::ParenClose,
        Op::Or,
        Op::Operand(Operand::Object(Object {
          name: "some".to_string(),
        })),
        Op::LessEq,
        Op::Operand(Operand::Object(Object {
          name: "val".to_string(),
        })),
        Op::ParenClose,
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_complex_expr2() {
  let result = Parser::parse(r"<% var1 >= var2 && var2 <= var3 || !var3  %>");
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "var1".to_string(),
        })),
        Op::GreaterEq,
        Op::Operand(Operand::Object(Object {
          name: "var2".to_string(),
        })),
        Op::And,
        Op::Operand(Operand::Object(Object {
          name: "var2".to_string(),
        })),
        Op::LessEq,
        Op::Operand(Operand::Object(Object {
          name: "var3".to_string(),
        })),
        Op::Or,
        Op::Not,
        Op::Operand(Operand::Object(Object {
          name: "var3".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_if_statement() {
  let result = Parser::parse(r#"<% if var1 >= var2 && var3 < "}" { "hello" } %>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Do(Tokens { ops: vec![] }),
      Action::If(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "var1".to_string(),
          })),
          Op::GreaterEq,
          Op::Operand(Operand::Object(Object {
            name: "var2".to_string(),
          })),
          Op::And,
          Op::Operand(Operand::Object(Object {
            name: "var3".to_string(),
          })),
          Op::Less,
          Op::Operand(Operand::Value(Value::from("}".to_string()))),
        ],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Value(Value::from(
          "hello".to_string(),
        )))],
      }),
      Action::End(),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_multiple_if_statement() {
  let result = Parser::parse(r#"<% if var1>=var2{if var2>var3{} if !var1 {}} %>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Do(Tokens { ops: vec![] }),
      Action::If(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "var1".to_string(),
          })),
          Op::GreaterEq,
          Op::Operand(Operand::Object(Object {
            name: "var2".to_string(),
          })),
        ],
      }),
      Action::Do(Tokens { ops: vec![] }),
      Action::If(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "var2".to_string(),
          })),
          Op::Greater,
          Op::Operand(Operand::Object(Object {
            name: "var3".to_string(),
          })),
        ],
      }),
      Action::Do(Tokens { ops: vec![] }),
      Action::End(),
      Action::If(Tokens {
        ops: vec![
          Op::Not,
          Op::Operand(Operand::Object(Object {
            name: "var1".to_string(),
          })),
        ],
      }),
      Action::Do(Tokens { ops: vec![] }),
      Action::End(),
      Action::End(),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_if_else_statement() {
  let result = Parser::parse(r#"<% if var1>=var2{ "b" } else if var1==3{"a"}else{"c"}%>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Do(Tokens { ops: vec![] }),
      Action::If(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "var1".to_string(),
          })),
          Op::GreaterEq,
          Op::Operand(Operand::Object(Object {
            name: "var2".to_string(),
          })),
        ],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Value(Value::from("b".to_string())))],
      }),
      Action::End(),
      Action::Else(),
      Action::If(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "var1".to_string(),
          })),
          Op::Equal,
          Op::Operand(Operand::Value(Value::from(3))),
        ],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Value(Value::from("a".to_string())))],
      }),
      Action::End(),
      Action::Else(),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Value(Value::from("c".to_string())))],
      }),
      Action::End(),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_while_statement() {
  let result = Parser::parse(r#"<% while var1 >= var2{ "hello"} %>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Do(Tokens { ops: vec![] }),
      Action::While(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "var1".to_string(),
          })),
          Op::GreaterEq,
          Op::Operand(Operand::Object(Object {
            name: "var2".to_string(),
          })),
        ],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Value(Value::from(
          "hello".to_string(),
        )))],
      }),
      Action::End(),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_for_statement() {
  let result = Parser::parse(r#"<% for a in vec{ "hello"} %>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Do(Tokens { ops: vec![] }),
      Action::For(Tokens {
        ops: vec![
          Op::Operand(Operand::Object(Object {
            name: "a".to_string(),
          })),
          Op::Operand(Operand::Keyword(Keyword::In)),
          Op::Operand(Operand::Object(Object {
            name: "vec".to_string(),
          })),
        ],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Value(Value::from(
          "hello".to_string(),
        )))],
      }),
      Action::End(),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_function() {
  let result = Parser::parse(r#"<% func(1+1, a, b) + x %>"#);
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "func".to_string(),
        })),
        Op::ParenOpen,
        Op::Operand(Operand::Value(Value::from(1))),
        Op::Plus,
        Op::Operand(Operand::Value(Value::from(1))),
        Op::Comma,
        Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        })),
        Op::Comma,
        Op::Operand(Operand::Object(Object {
          name: "b".to_string(),
        })),
        Op::ParenClose,
        Op::Plus,
        Op::Operand(Operand::Object(Object {
          name: "x".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_bracket() {
  let result = Parser::parse(r#"<% func(a[1][2]) + x %>"#);
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Object(Object {
          name: "func".to_string(),
        })),
        Op::ParenOpen,
        Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        })),
        Op::BracketOpen,
        Op::Operand(Operand::Value(Value::from(1))),
        Op::BracketClose,
        Op::BracketOpen,
        Op::Operand(Operand::Value(Value::from(2))),
        Op::BracketClose,
        Op::ParenClose,
        Op::Plus,
        Op::Operand(Operand::Object(Object {
          name: "x".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_property_accessor() {
  let result = Parser::parse(r#"<% 1 + a.b[123].c %>"#);
  let expected_expr = Parser {
    parse_tree: vec![Action::Do(Tokens {
      ops: vec![
        Op::Operand(Operand::Value(Value::from(1))),
        Op::Plus,
        Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        })),
        Op::Dot,
        Op::Operand(Operand::Object(Object {
          name: "b".to_string(),
        })),
        Op::BracketOpen,
        Op::Operand(Operand::Value(Value::from(123))),
        Op::BracketClose,
        Op::Dot,
        Op::Operand(Operand::Object(Object {
          name: "c".to_string(),
        })),
      ],
    })],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_tags_simple() {
  let template = r#"<html><% if a { %>some tag<% } %><body></body></html>"#;
  let result = Parser::parse(template);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Show(Show::Html { start: 0, end: 6 }),
      Action::Do(Tokens { ops: vec![] }),
      Action::If(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        }))],
      }),
      Action::Do(Tokens { ops: vec![] }),
      Action::Show(Show::Html { start: 18, end: 26 }),
      Action::Do(Tokens { ops: vec![] }),
      Action::End(),
      Action::Show(Show::Html { start: 33, end: 53 }),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
  assert_eq!(&template[18..26], "some tag");
  assert_eq!(&template[33..53], "<body></body></html>");
}

#[test]
fn parse_tags_escaped() {
  let result = Parser::parse(r#"<html><% if a { %><%= data %><% } %>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Show(Show::Html { start: 0, end: 6 }),
      Action::Do(Tokens { ops: vec![] }),
      Action::If(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        }))],
      }),
      Action::Do(Tokens { ops: vec![] }),
      Action::Show(Show::ExprEscaped(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "data".to_string(),
        }))],
      })),
      Action::Do(Tokens { ops: vec![] }),
      Action::End(),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_multiple_expressions() {
  let result = Parser::parse(r#"<html><% a; b; c %><%= a; b %><%- a; b  %>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Show(Show::Html { start: 0, end: 6 }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        }))],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "b".to_string(),
        }))],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "c".to_string(),
        }))],
      }),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        }))],
      }),
      Action::Show(Show::ExprEscaped(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "b".to_string(),
        }))],
      })),
      Action::Do(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "a".to_string(),
        }))],
      }),
      Action::Show(Show::ExprUnescaped(Tokens {
        ops: vec![Op::Operand(Operand::Object(Object {
          name: "b".to_string(),
        }))],
      })),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_ignore_comment() {
  let result = Parser::parse(r#"<html><%# some comment %></html>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Show(Show::Html { start: 0, end: 6 }),
      Action::Show(Show::Html { start: 25, end: 32 }),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}

#[test]
fn parse_percent_tag() {
  let result = Parser::parse(r#"<html><%% %></html>"#);
  let expected_expr = Parser {
    parse_tree: vec![
      Action::Show(Show::Html { start: 0, end: 6 }),
      Action::Show(Show::Html { start: 8, end: 9 }),
      Action::Show(Show::Html { start: 12, end: 19 }),
    ],
  };

  assert_eq!(result.unwrap(), expected_expr);
}
