#[cfg(feature = "plugin")]
pub mod runtime;

use rspack_intern::Atom;
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::{
  Ast, AstNode, BigIntLiteral, CommentKind as NextCommentKind, CommentPosition, Expr, ExprData,
  IdentifierName, NumericLiteral, PrivateIdentifier, PropertyKey, PropertyKeyData,
  Span as NextAstSpan, StringLiteral, SubRange,
};

/// The resolved shape of a property key.
///
/// SWC Next 0.2.2+ collapsed `PropertyKeyData` into `IdentifierName | Expr`,
/// so literal keys are now nested inside `Expr`. This enum restores the
/// pre-0.2.2 shape for callers that matched the literal variants directly.
#[derive(Debug, Clone, Copy)]
pub enum PropertyKeyValue {
  IdentifierName(IdentifierName),
  StringLiteral(StringLiteral),
  NumericLiteral(NumericLiteral),
  BigIntLiteral(BigIntLiteral),
  PrivateIdentifier(PrivateIdentifier),
  OtherExpr(Expr),
}

pub fn classify_property_key(ast: &Ast<'_>, key: PropertyKey) -> PropertyKeyValue {
  match ast.property_key_data(key) {
    PropertyKeyData::IdentifierName(identifier) => PropertyKeyValue::IdentifierName(identifier),
    PropertyKeyData::Expr(expression) => match ast.expr_data(expression) {
      ExprData::StringLiteral(node) => PropertyKeyValue::StringLiteral(node),
      ExprData::NumericLiteral(node) => PropertyKeyValue::NumericLiteral(node),
      ExprData::BigIntLiteral(node) => PropertyKeyValue::BigIntLiteral(node),
      ExprData::PrivateIdentifier(node) => PropertyKeyValue::PrivateIdentifier(node),
      _ => PropertyKeyValue::OtherExpr(expression),
    },
  }
}

pub trait AstSubRangeExt {
  fn first<T>(&self, range: SubRange<T>) -> Option<T>
  where
    T: AstNode;

  fn second<T>(&self, range: SubRange<T>) -> Option<T>
  where
    T: AstNode;

  fn nodes<'a, T>(&'a self, range: SubRange<T>) -> impl DoubleEndedIterator<Item = T> + 'a
  where
    T: AstNode + 'a;

  fn optional_nodes<'a, T>(
    &'a self,
    range: SubRange<Option<T>>,
  ) -> impl DoubleEndedIterator<Item = Option<T>> + 'a
  where
    T: AstNode + 'a;
}

impl AstSubRangeExt for Ast<'_> {
  #[inline]
  fn first<T>(&self, range: SubRange<T>) -> Option<T>
  where
    T: AstNode,
  {
    range.get_node(self, 0)
  }

  #[inline]
  fn second<T>(&self, range: SubRange<T>) -> Option<T>
  where
    T: AstNode,
  {
    range.get_node(self, 1)
  }

  #[inline]
  fn nodes<'a, T>(&'a self, range: SubRange<T>) -> impl DoubleEndedIterator<Item = T> + 'a
  where
    T: AstNode + 'a,
  {
    range.iter().map(move |id| self.get_node_in_sub_range(id))
  }

  #[inline]
  fn optional_nodes<'a, T>(
    &'a self,
    range: SubRange<Option<T>>,
  ) -> impl DoubleEndedIterator<Item = Option<T>> + 'a
  where
    T: AstNode + 'a,
  {
    range.iter().map(move |id| self.get_node_in_sub_range(id))
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RspackComment<'a> {
  pub span: NextAstSpan,
  pub kind: NextCommentKind,
  pub text: &'a str,
}

#[derive(Debug)]
pub enum CommentList<'a> {
  One(RspackComment<'a>),
  Many(Vec<RspackComment<'a>>),
}

impl<'a> std::ops::Deref for CommentList<'a> {
  type Target = [RspackComment<'a>];

  fn deref(&self) -> &Self::Target {
    match self {
      Self::One(comment) => std::slice::from_ref(comment),
      Self::Many(comments) => comments,
    }
  }
}

#[derive(Debug, Default)]
pub struct RspackComments<'a> {
  pub leading: FxHashMap<u32, CommentList<'a>>,
  pub trailing: FxHashMap<u32, CommentList<'a>>,
}

impl<'a> RspackComments<'a> {
  pub fn from_ast(ast: &'a Ast<'a>) -> Self {
    let source = ast.source();
    let mut comments = Self::default();
    let mut leading = 0;
    let mut trailing = 0;
    for group in ast
      .comments()
      .chunk_by(|a, b| a.attached_to == b.attached_to && a.position == b.position)
    {
      match group[0].position {
        CommentPosition::Leading => leading += 1,
        CommentPosition::Trailing => trailing += 1,
      }
    }
    comments.leading.reserve(leading);
    comments.trailing.reserve(trailing);
    for comment in ast.comments() {
      let value = ast.get_utf8(comment.value(source.as_bytes()));
      let item = RspackComment {
        span: comment.span,
        kind: comment.kind,
        text: value,
      };
      let map = match comment.position {
        CommentPosition::Leading => &mut comments.leading,
        CommentPosition::Trailing => &mut comments.trailing,
      };
      map
        .entry(comment.attached_to)
        .and_modify(|list| match list {
          CommentList::One(first) => {
            let mut items = Vec::with_capacity(4);
            items.extend([*first, item]);
            *list = CommentList::Many(items);
          }
          CommentList::Many(items) => items.push(item),
        })
        .or_insert(CommentList::One(item));
    }
    comments
  }

  pub fn has_flag(&self, pos: u32, flag: &str) -> bool {
    let matches_flag = |line: &str| {
      line.len() == flag.len() + 5
        && (line.starts_with("#__") || line.starts_with("@__"))
        && line.ends_with("__")
        && flag == &line[3..line.len() - 2]
    };
    self.leading.get(&pos).is_some_and(|comment_list| {
      comment_list.iter().any(|comment| match comment.kind {
        NextCommentKind::Block => comment
          .text
          .lines()
          .any(|line| matches_flag(line.trim_start_matches(['*', ' ']).trim())),
        NextCommentKind::Line => matches_flag(comment.text.trim()),
      })
    })
  }
}

pub fn get_swc_next_comments(
  comments: &RspackComments<'_>,
  lo: u32,
  hi: u32,
) -> Vec<(bool, String)> {
  let mut result = vec![];
  let mut visited = FxHashSet::<NextAstSpan>::default();

  for comment in comments
    .leading
    .get(&lo)
    .into_iter()
    .chain(comments.trailing.get(&hi))
    .flat_map(|list| list.iter())
  {
    if visited.insert(comment.span) {
      result.push((
        matches!(comment.kind, NextCommentKind::Line),
        comment.text.to_owned(),
      ));
    }
  }

  result
}

pub fn normalize_custom_filename(source: &str) -> &str {
  if source.starts_with('<') && source.ends_with('>') {
    &source[1..source.len() - 1] // remove '<' and '>' for swc FileName::Custom
  } else {
    source
  }
}

pub fn join_atom<'a, T: Iterator<Item = &'a Atom>>(mut iter: T, separator: &str) -> String {
  let mut ret = String::new();
  if let Some(item) = iter.next() {
    ret.push_str(item);
  }
  for item in iter {
    ret.push_str(separator);
    ret.push_str(item);
  }
  ret
}

#[test]
fn test_normalize_custom_filename() {
  let input = "<custom_filename>";
  let expected_output = "custom_filename";
  assert_eq!(normalize_custom_filename(input), expected_output);
}
