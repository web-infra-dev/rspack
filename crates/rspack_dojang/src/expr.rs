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
  fn add_op(&mut self, op: Op) -> Result<(), String> {
    let tokens = match self {
      Action::Show(Show::ExprEscaped(tokens) | Show::ExprUnescaped(tokens))
      | Action::If(tokens)
      | Action::While(tokens)
      | Action::For(tokens)
      | Action::Do(tokens) => tokens,
      _ => return Err(format!("Cannot add op to {self:?}; op {op:?}")),
    };
    tokens.ops.push(op);
    Ok(())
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
    Self::parse_with_delimiters(
      template,
      DojangOptions::DEFAULT_ESCAPE,
      DojangOptions::DEFAULT_UNESCAPE,
    )
  }

  pub fn parse_with_options(template: &str, options: &DojangOptions) -> Result<Self, String> {
    Self::parse_with_delimiters(template, &options.escape, &options.unescape)
  }

  fn parse_with_delimiters(template: &str, escape: &str, unescape: &str) -> Result<Self, String> {
    let mut parse_tree = Vec::with_capacity((template.len() / 64).clamp(4, 64));
    let bytes = template.as_bytes();
    // Both delimiters contain a percent sign. Scan for it once and keep all
    // ranges relative to the original template, including literal percent tags.
    let mut percents = template.match_indices('%').map(|(index, _)| index);
    let mut offset = 0;
    while let Some(open) = percents.find(|&i| i > offset && bytes[i - 1] == b'<') {
      if offset < open - 1 {
        parse_tree.push(Action::Show(Show::Html {
          start: offset,
          end: open - 1,
        }));
      }
      let close = percents
        .find(|&i| bytes.get(i + 1) == Some(&b'>'))
        .ok_or_else(|| "Unmatched %> tag found".to_string())?;
      offset = close + 2;
      let tag = &template[open + 1..close];
      let first = bytes[open + 1];
      let tokens = Tokens { ops: Vec::new() };
      let body = if escape.as_bytes() == [first] && !tag.is_empty() {
        parse_tree.push(Action::Show(Show::ExprEscaped(tokens)));
        &tag[1..]
      } else if unescape.as_bytes() == [first] && !tag.is_empty() {
        parse_tree.push(Action::Show(Show::ExprUnescaped(tokens)));
        &tag[1..]
      } else {
        match first {
          b'#' => continue,
          b'%' => {
            parse_tree.push(Action::Show(Show::Html {
              start: open + 1,
              end: open + 2,
            }));
            continue;
          }
          _ => {
            parse_tree.push(Action::Do(tokens));
            tag
          }
        }
      };
      Self::parse_tag(body, &mut parse_tree)?;
    }
    if offset < template.len() {
      parse_tree.push(Action::Show(Show::Html {
        start: offset,
        end: template.len(),
      }));
    }
    Ok(Parser { parse_tree })
  }

  fn parse_tag(template: &str, parse_tree: &mut Vec<Action<Tokens>>) -> Result<(), String> {
    let mut current = 0;
    let mut token_begin = 0;
    let bytes = template.as_bytes();
    let len = bytes.len();

    while current < len {
      let byte = bytes[current];

      // Check string literal.
      if byte == b'"' || byte == b'\'' {
        let end = Self::string_literal_end(template, current)
          .ok_or_else(|| format!("Unterminated string in template tag '{template}'"))?;
        parse_tree
          .last_mut()
          .unwrap()
          .add_op(Op::Operand(Operand::Value(Value::from(
            &template[current + 1..end],
          ))))?;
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
          Self::handle_operand(&template[token_begin..current], parse_tree)?;
        }

        current = Parser::handle_operator(template, current, parse_tree.last_mut().unwrap())?;
        token_begin = current;
        continue;
      }

      match byte {
        b' ' | b'\t' | b'\r' | b'\n' => {
          if token_begin != current {
            Self::handle_token(&template[token_begin..current], parse_tree)?;
          }
          token_begin = current + 1;
        }
        b'{' => {
          if token_begin != current {
            Self::handle_token(&template[token_begin..current], parse_tree)?;
          }
          parse_tree.push(Action::Do(Tokens { ops: Vec::new() }));
          token_begin = current + 1;
        }
        b'}' => {
          if token_begin != current {
            Self::handle_token(&template[token_begin..current], parse_tree)?;
          }
          parse_tree.push(Action::End());
          token_begin = current + 1;
        }
        b';' => {
          if token_begin != current {
            Self::handle_token(&template[token_begin..current], parse_tree)?;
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
      Self::handle_token(&template[token_begin..len], parse_tree)?;
    }
    Ok(())
  }

  // Only an odd run of backslashes escapes a quote. Preserve the raw
  // literal contents, including the backslashes, as Dojang always has.
  fn string_literal_end(template: &str, start: usize) -> Option<usize> {
    let quote = char::from(template.as_bytes()[start]);
    let body = &template[start + 1..];
    body.match_indices(quote).find_map(|(index, _)| {
      let backslashes = body.as_bytes()[..index]
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'\\')
        .count();
      backslashes.is_multiple_of(2).then_some(start + 1 + index)
    })
  }

  fn handle_operator(
    template: &str,
    start: usize,
    action: &mut Action<Tokens>,
  ) -> Result<usize, String> {
    let (op, len) = match &template.as_bytes()[start..] {
      [b'&', b'&', ..] => (Op::And, 2),
      [b'|', b'|', ..] => (Op::Or, 2),
      [b'=', b'=', ..] => (Op::Equal, 2),
      [b'!', b'=', ..] => (Op::NotEqual, 2),
      [b'<', b'=', ..] => (Op::LessEq, 2),
      [b'>', b'=', ..] => (Op::GreaterEq, 2),
      [b'!', ..] => (Op::Not, 1),
      [b'(', ..] => (Op::ParenOpen, 1),
      [b')', ..] => (Op::ParenClose, 1),
      [b'[', ..] => (Op::BracketOpen, 1),
      [b']', ..] => (Op::BracketClose, 1),
      [b'<', ..] => (Op::Less, 1),
      [b'>', ..] => (Op::Greater, 1),
      [b'=', ..] => (Op::Assign, 1),
      [b'+', ..] => (Op::Plus, 1),
      [b'-', ..] => (Op::Minus, 1),
      [b'*', ..] => (Op::Multiply, 1),
      [b'/', ..] => (Op::Divide, 1),
      [b',', ..] => (Op::Comma, 1),
      [b'.', ..] => (Op::Dot, 1),
      _ => return Err(format!("Unknown operator in '{template}' at byte {start}")),
    };
    action.add_op(op)?;
    Ok(start + len)
  }

  fn handle_token(token: &str, parse_tree: &mut Vec<Action<Tokens>>) -> Result<(), String> {
    match token {
      "if" => parse_tree.push(Action::If(Tokens { ops: Vec::new() })),
      "while" => parse_tree.push(Action::While(Tokens { ops: Vec::new() })),
      "for" => parse_tree.push(Action::For(Tokens { ops: Vec::new() })),
      "else" => parse_tree.push(Action::Else()),
      _ => return Self::handle_operand(token, parse_tree),
    }
    Ok(())
  }

  fn handle_operand(mut operand: &str, parse_tree: &mut Vec<Action<Tokens>>) -> Result<(), String> {
    if operand.is_empty() {
      return Ok(());
    }

    let bytes = operand.as_bytes();
    if bytes[0].is_ascii_whitespace()
      || bytes[bytes.len() - 1].is_ascii_whitespace()
      || !bytes[0].is_ascii()
      || !bytes[bytes.len() - 1].is_ascii()
    {
      operand = operand.trim();
      if operand.is_empty() {
        return Ok(());
      }
    }

    if let Action::End() = parse_tree.last().unwrap() {
      parse_tree.push(Action::Do(Tokens { ops: Vec::new() }));
    }

    let action = parse_tree.last_mut().unwrap();

    let value = match operand {
      "in" => Operand::Keyword(Keyword::In),
      "break" => Operand::Keyword(Keyword::Break),
      "continue" => Operand::Keyword(Keyword::Continue),
      _ if operand.as_bytes()[0].is_ascii_digit() => {
        if operand.as_bytes().contains(&b'.') {
          Operand::Value(Value::from(operand.parse().unwrap_or(0.0)))
        } else {
          Operand::Value(Value::from(operand.parse().unwrap_or(0)))
        }
      }
      _ => Operand::Object(Object {
        name: operand.to_string(),
      }),
    };
    action.add_op(Op::Operand(value))
  }
}

pub fn operator_num_operands(op: &Op) -> usize {
  match op {
    Op::Not => 1,
    _ => 2,
  }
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
