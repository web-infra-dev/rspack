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

// Bound recursive descent through groups, assignments, calls and subscripts.
// Flat operator chains and for-loop headers don't consume additional depth.
const MAX_EXPR_DEPTH: u8 = 64;

struct EvalParser {
  ops: std::iter::Peekable<std::vec::IntoIter<Op>>,
  nodes: SmallVec<[Option<Node>; 8]>,
  stack: SmallVec<[usize; 16]>,
}

impl EvalParser {
  fn new(ops: std::vec::IntoIter<Op>) -> Self {
    Self {
      ops: ops.peekable(),
      nodes: SmallVec::new(),
      stack: SmallVec::new(),
    }
  }

  fn push(&mut self, node: Node) -> usize {
    let index = self.nodes.len();
    self.nodes.push(Some(node));
    index
  }

  fn parse_expr(&mut self, min_bp: u8, depth: u8) -> Result<usize, String> {
    if depth == MAX_EXPR_DEPTH {
      return Err("Expression nesting limit exceeded".to_string());
    }
    let mut left = self.parse_prefix(depth)?;
    while let Some(op) = self.ops.peek() {
      let Some(bp) = binary_binding_power(op) else {
        // The expression language allows adjacent operands such as `for a in b`,
        // which the legacy stack evaluator flattened in source order. Grouped
        // expressions such as `for a in (b)` are adjacent operands too.
        if min_bp == 0 && matches!(op, Op::Operand(_) | Op::ParenOpen | Op::Not) {
          let right = self.parse_expr(1, depth + 1)?;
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
      let right = self.parse_expr(right_min_bp, depth + 1)?;
      left = self.push(Node::Binary { op, left, right });
    }
    Ok(left)
  }

  fn parse_prefix(&mut self, depth: u8) -> Result<usize, String> {
    let mut negations = 0;
    while matches!(self.ops.peek(), Some(Op::Not)) {
      self.ops.next();
      negations += 1;
    }
    let mut operand = self.parse_primary(depth)?;
    for _ in 0..negations {
      operand = self.push(Node::Unary {
        op: Op::Not,
        operand,
      });
    }
    Ok(operand)
  }

  fn parse_primary(&mut self, depth: u8) -> Result<usize, String> {
    let op = self
      .ops
      .next()
      .ok_or_else(|| "Unexpected end of expression".to_string())?;
    match op {
      Op::ParenOpen => {
        let inner = self.parse_expr(0, depth + 1)?;
        match self.ops.next() {
          Some(Op::ParenClose) => Ok(inner),
          _ => Err("Expression does not have closing ')'".to_string()),
        }
      }
      Op::Operand(Operand::Object(object)) => match self.ops.peek() {
        Some(Op::ParenOpen) => {
          self.ops.next();
          self.parse_function_call(object.name, depth)
        }
        Some(Op::BracketOpen | Op::Dot) => self.parse_accessor(object.name, depth),
        _ => Ok(self.push(Node::Leaf(Expr::Op(Op::Operand(Operand::Object(object)))))),
      },
      Op::Operand(operand) => Ok(self.push(Node::Leaf(Expr::Op(Op::Operand(operand))))),
      other => Err(format!("Unexpected operator {other:?}")),
    }
  }

  fn parse_function_call(&mut self, name: String, depth: u8) -> Result<usize, String> {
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

        let node = self.parse_expr(0, depth + 1)?;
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

  fn parse_accessor(&mut self, name: String, depth: u8) -> Result<usize, String> {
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

          let node = self.parse_expr(0, depth + 1)?;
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
  fn single(expr: Expr) -> Self {
    Self { expr: vec![expr] }
  }

  pub fn new(expr: Tokens) -> Result<Eval, String> {
    let mut ops = expr.ops.into_iter();
    // Most runtime interpolations are a name or a helper call with one
    // literal or variable argument. Neither needs a precedence tree.
    match ops.as_slice() {
      [] => return Ok(Self { expr: Vec::new() }),
      [Op::Operand(_)] => return Ok(Self::single(Expr::Op(ops.next().unwrap()))),
      [
        Op::Operand(Operand::Object(_)),
        Op::ParenOpen,
        Op::Operand(_),
        Op::ParenClose,
      ] => {
        let Some(Op::Operand(Operand::Object(object))) = ops.next() else {
          unreachable!();
        };
        let param = Self::single(Expr::Op(ops.nth(1).unwrap()));
        return Ok(Self::single(Expr::Function(Function {
          name: object.name,
          params: vec![param],
          is_accessor: false,
        })));
      }
      _ => {}
    }

    let mut parser = EvalParser::new(ops);
    let root = parser.parse_expr(0, 0)?;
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
  let tokens = vec![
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

  let eval = Eval::new(Tokens { ops: tokens }).unwrap();
  let [
    Expr::Op(Op::Plus),
    Expr::Function(accessor),
    Expr::Op(Op::Operand(Operand::Value(rhs))),
  ] = eval.expr.as_slice()
  else {
    panic!("Expected a.b[123].c + 123, got {eval:?}");
  };
  assert!(accessor.is_accessor);
  assert_eq!(accessor.name, "a");
  assert_eq!(
    accessor.params,
    [Value::from("b"), Value::from(123), Value::from("c")]
      .map(|value| Eval::single(Expr::Op(Op::Operand(Operand::Value(value)))))
  );
  assert_eq!(rhs, &Value::from(123));
}
