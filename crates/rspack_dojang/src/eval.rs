use serde_json::Value;
use smallvec::SmallVec;

use crate::expr::*;

// Evaluate the parsed expression.
#[derive(PartialEq, Debug, Clone)]
pub struct Eval {
  pub expr: Vec<Expr>,
}

#[derive(PartialEq, Debug, Clone)]
pub enum Expr {
  Op(Op),
  Function(Function),
}

#[derive(PartialEq, Debug, Clone)]
pub struct Function {
  pub name: String,
  pub params: Vec<Eval>,

  // Accessor (e.g obj[]) is treated as a function.
  pub is_accessor: bool,
}

enum Node {
  Leaf(Expr),
  Unary { op: Op, operand: usize },
  Binary { op: Op, left: usize, right: usize },
  Concat { left: usize, right: usize },
}

struct EvalParser {
  ops: std::iter::Peekable<std::vec::IntoIter<Op>>,
  nodes: SmallVec<[Option<Node>; 8]>,
  stack: SmallVec<[usize; 16]>,
}

impl EvalParser {
  fn new(ops: Vec<Op>) -> Self {
    Self {
      ops: ops.into_iter().peekable(),
      nodes: SmallVec::new(),
      stack: SmallVec::new(),
    }
  }

  fn push(&mut self, node: Node) -> usize {
    let index = self.nodes.len();
    self.nodes.push(Some(node));
    index
  }

  fn parse_expr(&mut self, min_bp: u8) -> Result<usize, String> {
    let mut left = self.parse_prefix()?;
    while let Some(op) = self.ops.peek() {
      let Some(bp) = binary_binding_power(op) else {
        // The expression language allows adjacent operands such as `for a in b`,
        // which the legacy stack evaluator flattened in source order. Grouped
        // expressions such as `for a in (b)` are adjacent operands too.
        if min_bp == 0 && matches!(op, Op::Operand(_) | Op::ParenOpen | Op::Not) {
          let right = self.parse_expr(0)?;
          left = self.push(Node::Concat { left, right });
          continue;
        }
        break;
      };
      if bp < min_bp {
        break;
      }

      let op = self.ops.next().unwrap();
      let right_min_bp = if matches!(op, Op::Assign) { bp } else { bp + 1 };
      let right = self.parse_expr(right_min_bp)?;
      left = self.push(Node::Binary { op, left, right });
    }
    Ok(left)
  }

  fn parse_prefix(&mut self) -> Result<usize, String> {
    let op = self
      .ops
      .next()
      .ok_or_else(|| "Unexpected end of expression".to_string())?;
    match op {
      Op::Not => {
        let operand = self.parse_prefix()?;
        Ok(self.push(Node::Unary {
          op: Op::Not,
          operand,
        }))
      }
      Op::ParenOpen => {
        let inner = self.parse_expr(0)?;
        match self.ops.next() {
          Some(Op::ParenClose) => Ok(inner),
          _ => Err("Expression does not have closing ')'".to_string()),
        }
      }
      Op::Operand(Operand::Object(object)) => match self.ops.peek() {
        Some(Op::ParenOpen) => {
          self.ops.next();
          self.parse_function_call(object.name)
        }
        Some(Op::BracketOpen | Op::Dot) => self.parse_accessor(object.name),
        _ => Ok(self.push(Node::Leaf(Expr::Op(Op::Operand(Operand::Object(object)))))),
      },
      Op::Operand(operand) => Ok(self.push(Node::Leaf(Expr::Op(Op::Operand(operand))))),
      other => Err(format!("Unexpected operator {other:?}")),
    }
  }

  fn parse_function_call(&mut self, name: String) -> Result<usize, String> {
    let mut params = Vec::new();
    if matches!(self.ops.peek(), Some(Op::ParenClose)) {
      self.ops.next();
    } else {
      loop {
        if matches!(self.ops.peek(), Some(Op::Comma)) {
          params.push(Eval { expr: Vec::new() });
          self.ops.next();
          if matches!(self.ops.peek(), Some(Op::ParenClose)) {
            self.ops.next();
            break;
          }
          continue;
        }

        let node = self.parse_expr(0)?;
        let expr = self.flatten(node);
        params.push(Eval { expr });

        match self.ops.next() {
          Some(Op::Comma) => {
            if matches!(self.ops.peek(), Some(Op::ParenClose)) {
              self.ops.next();
              break;
            }
          }
          Some(Op::ParenClose) => break,
          _ => return Err(format!("Function does not have closing ')'. {name}")),
        }
      }
    }

    Ok(self.push(Node::Leaf(Expr::Function(Function {
      name,
      params,
      is_accessor: false,
    }))))
  }

  fn parse_accessor(&mut self, name: String) -> Result<usize, String> {
    let mut params = Vec::new();
    loop {
      match self.ops.peek() {
        Some(Op::Dot) => {
          self.ops.next();
          match self.ops.next() {
            Some(Op::Operand(Operand::Object(object))) => {
              params.push(Eval {
                expr: vec![Expr::Op(Op::Operand(Operand::Value(Value::from(
                  object.name,
                ))))],
              });
            }
            other => {
              return Err(format!(
                "Only raw string should come after dot, you gave : {other:?}"
              ));
            }
          }
        }
        Some(Op::BracketOpen) => {
          self.ops.next();
          if matches!(self.ops.peek(), Some(Op::BracketClose)) {
            self.ops.next();
            params.push(Eval { expr: Vec::new() });
            continue;
          }

          let node = self.parse_expr(0)?;
          let expr = self.flatten(node);
          params.push(Eval { expr });

          match self.ops.next() {
            Some(Op::BracketClose) => {}
            _ => return Err(format!("Function does not have closing ']'. {name}")),
          }
        }
        _ => break,
      }
    }

    Ok(self.push(Node::Leaf(Expr::Function(Function {
      name,
      params,
      is_accessor: true,
    }))))
  }

  fn flatten(&mut self, root: usize) -> Vec<Expr> {
    let mut result = Vec::new();
    self.stack.clear();
    self.stack.push(root);
    while let Some(index) = self.stack.pop() {
      match self.nodes[index].take().unwrap() {
        Node::Leaf(expr) => result.push(expr),
        Node::Unary { op, operand } => {
          result.push(Expr::Op(op));
          self.stack.push(operand);
        }
        Node::Binary { op, left, right } => {
          result.push(Expr::Op(op));
          self.stack.push(right);
          self.stack.push(left);
        }
        Node::Concat { left, right } => {
          self.stack.push(right);
          self.stack.push(left);
        }
      }
    }
    result
  }
}

fn binary_binding_power(op: &Op) -> Option<u8> {
  match op {
    Op::Assign => Some(1),
    Op::Or => Some(2),
    Op::And => Some(3),
    Op::Equal | Op::NotEqual => Some(4),
    Op::Less | Op::LessEq | Op::Greater | Op::GreaterEq => Some(5),
    Op::Plus | Op::Minus => Some(6),
    Op::Multiply | Op::Divide => Some(7),
    _ => None,
  }
}

impl Eval {
  pub fn new(expr: Tokens) -> Result<Eval, String> {
    let ops = expr.ops;
    if ops.is_empty() {
      return Ok(Eval { expr: Vec::new() });
    }

    if ops.len() == 1 && matches!(&ops[0], Op::Operand(_)) {
      let Some(Op::Operand(operand)) = ops.into_iter().next() else {
        unreachable!();
      };
      return Ok(Eval {
        expr: vec![Expr::Op(Op::Operand(operand))],
      });
    }

    let mut parser = EvalParser::new(ops);
    let root = parser.parse_expr(0)?;
    if parser.ops.peek().is_some() {
      return Err(format!(
        "Unexpected token after expression: {:?}",
        parser.ops.peek()
      ));
    }
    let expr = parser.flatten(root);
    Ok(Eval { expr })
  }

  pub fn is_empty(&self) -> bool {
    self.expr.is_empty()
  }

  pub fn get_keyword(&self) -> Option<Keyword> {
    if self.expr.len() != 1 {
      return None;
    }

    match self.expr.first().unwrap() {
      Expr::Op(Op::Operand(Operand::Keyword(keyword))) => Some(keyword.clone()),
      _ => None,
    }
  }
}

#[cfg(test)]
fn get_tokens_belong_to_accessor(
  ops: &mut Vec<Op>,
  mut inst_index: usize,
) -> Result<Vec<Op>, String> {
  let function_start = inst_index;

  inst_index += 1;

  let mut opened_paren = 0;
  'single_property: loop {
    while inst_index < ops.len() {
      match &ops[inst_index] {
        Op::BracketOpen => {
          opened_paren += 1;
        }
        Op::BracketClose => {
          opened_paren -= 1;
          if opened_paren == 0 {
            break;
          }
        }
        Op::Dot => {
          if opened_paren == 0 {
            match ops.get(inst_index + 1) {
              Some(Op::Operand(Operand::Object(_))) => {
                inst_index += 2;
                continue;
              }
              _ => {
                return Err(format!(
                  "Only raw string should come after dot, you gave : {:?}",
                  ops.get(inst_index + 1)
                ));
              }
            }
          }
        }
        _ => {
          if opened_paren == 0 {
            break 'single_property;
          }
        }
      }

      inst_index += 1;
    }

    // Property accessor can be chained.
    // (e.g obj[...][...][...])
    // In this case, entire [...][...][...] will be included.
    match ops.get(inst_index + 1) {
      Some(Op::BracketOpen | Op::Dot) => {
        inst_index += 1;
      }
      _ => {
        inst_index += 1;
        break;
      }
    }
  }

  if opened_paren != 0 {
    return Err(format!("Function does not have closing ']'. {ops:?}"));
  }

  Ok(ops.drain(function_start..inst_index).collect())
}

#[test]
fn create_simple_unary() {
  let expr = Tokens {
    ops: vec![
      Op::Not,
      Op::Operand(Operand::Object(Object {
        name: "some_value".to_string(),
      })),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Not),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "some_value".to_string(),
      }))),
    ],
  };

  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn create_multiple_unary_expr() {
  let expr = Tokens {
    ops: vec![
      Op::Not,
      Op::Not,
      Op::Not,
      Op::Operand(Operand::Object(Object {
        name: "some_value".to_string(),
      })),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Not),
      Expr::Op(Op::Not),
      Expr::Op(Op::Not),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "some_value".to_string(),
      }))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn create_simple_binary_expr() {
  let expr = Tokens {
    ops: vec![
      Op::Operand(Operand::Object(Object {
        name: "some".to_string(),
      })),
      Op::Equal,
      Op::Operand(Operand::Value(Value::from(3))),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Equal),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "some".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Value(Value::from(3)))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn create_binary_with_unary_expr() {
  let expr = Tokens {
    ops: vec![
      Op::Operand(Operand::Object(Object {
        name: "some".to_string(),
      })),
      Op::Equal,
      Op::Not,
      Op::Not,
      Op::Operand(Operand::Value(Value::from(3))),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Equal),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "some".to_string(),
      }))),
      Expr::Op(Op::Not),
      Expr::Op(Op::Not),
      Expr::Op(Op::Operand(Operand::Value(Value::from(3)))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn create_complex_expr() {
  let expr = Tokens {
    ops: vec![
      Op::Not,
      Op::Operand(Operand::Object(Object {
        name: "some_value".to_string(),
      })),
      Op::And,
      Op::ParenOpen,
      Op::Not,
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
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::And),
      Expr::Op(Op::Not),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "some_value".to_string(),
      }))),
      Expr::Op(Op::Or),
      Expr::Op(Op::Not),
      Expr::Op(Op::NotEqual),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var1".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var2".to_string(),
      }))),
      Expr::Op(Op::LessEq),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "some".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "val".to_string(),
      }))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn create_complex_expr2() {
  let expr = Tokens {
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
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Or),
      Expr::Op(Op::And),
      Expr::Op(Op::GreaterEq),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var1".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var2".to_string(),
      }))),
      Expr::Op(Op::LessEq),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var2".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var3".to_string(),
      }))),
      Expr::Op(Op::Not),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "var3".to_string(),
      }))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn check_assign_op() {
  let expr = Tokens {
    ops: vec![
      Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      })),
      Op::Assign,
      Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      })),
      Op::And,
      Op::Operand(Operand::Value(Value::from(3))),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Assign),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      }))),
      Expr::Op(Op::And),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Value(Value::from(3)))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn check_multiple_assign() {
  let expr = Tokens {
    ops: vec![
      Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      })),
      Op::Assign,
      Op::Operand(Operand::Object(Object {
        name: "b".to_string(),
      })),
      Op::Assign,
      Op::Operand(Operand::Object(Object {
        name: "c".to_string(),
      })),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Assign),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      }))),
      Expr::Op(Op::Assign),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "b".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "c".to_string(),
      }))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}
#[test]
fn arithmetic_expression() {
  let expr = Tokens {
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
      Op::Plus,
      Op::Operand(Operand::Value(Value::from(1))),
      Op::Plus,
      Op::Operand(Operand::Value(Value::from(2))),
    ],
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Plus),
      Expr::Op(Op::Plus),
      Expr::Op(Op::Multiply),
      Expr::Op(Op::Minus),
      Expr::Op(Op::Plus),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "a".to_string(),
      }))),
      Expr::Op(Op::Multiply),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "b".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "c".to_string(),
      }))),
      Expr::Op(Op::Divide),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "e".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "d".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "f".to_string(),
      }))),
      Expr::Op(Op::Operand(Operand::Value(Value::from(1)))),
      Expr::Op(Op::Operand(Operand::Value(Value::from(2)))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn function_expr() {
  let expr = Tokens {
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
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Plus),
      Expr::Function(Function {
        name: "func".to_string(),
        params: vec![
          Eval {
            expr: vec![
              Expr::Op(Op::Plus),
              Expr::Op(Op::Operand(Operand::Value(Value::from(1)))),
              Expr::Op(Op::Operand(Operand::Value(Value::from(1)))),
            ],
          },
          Eval {
            expr: vec![Expr::Op(Op::Operand(Operand::Object(Object {
              name: "a".to_string(),
            })))],
          },
          Eval {
            expr: vec![Expr::Op(Op::Operand(Operand::Object(Object {
              name: "b".to_string(),
            })))],
          },
        ],
        is_accessor: false,
      }),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "x".to_string(),
      }))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn bracket_expr() {
  let expr = Tokens {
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
  };

  let expected_eval = Eval {
    expr: vec![
      Expr::Op(Op::Plus),
      Expr::Function(Function {
        name: "func".to_string(),
        params: vec![Eval {
          expr: vec![Expr::Function(Function {
            name: "a".to_string(),
            params: vec![
              Eval {
                expr: vec![Expr::Op(Op::Operand(Operand::Value(Value::from(1))))],
              },
              Eval {
                expr: vec![Expr::Op(Op::Operand(Operand::Value(Value::from(2))))],
              },
            ],
            is_accessor: true,
          })],
        }],
        is_accessor: false,
      }),
      Expr::Op(Op::Operand(Operand::Object(Object {
        name: "x".to_string(),
      }))),
    ],
  };
  assert_eq!(Eval::new(expr).unwrap(), expected_eval);
}

#[test]
fn get_tokens_belong_to_accessor_test() {
  let mut tokens = vec![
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
    Op::Plus,
    Op::Operand(Operand::Value(Value::from(123))),
  ];

  let expected = vec![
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
  ];

  assert_eq!(
    get_tokens_belong_to_accessor(&mut tokens, 0).unwrap(),
    expected
  );
}
