#[cfg(feature = "plugin")]
pub mod runtime;

use rspack_intern::Atom;
use swc_next_ecma_ast::{
  Ast, AstNode, BigIntLiteral, Comment as NextComment, CommentKind as NextCommentKind, Expr,
  ExprData, IdentifierName, NumericLiteral, PrivateIdentifier, PropertyKey, PropertyKeyData,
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

#[derive(Debug, Default, Clone, Copy)]
pub struct RspackComments<'a> {
  source: &'a str,
  comments: &'a [NextComment],
}

impl<'a> RspackComments<'a> {
  pub fn from_ast(ast: &'a Ast<'_>) -> Self {
    Self {
      source: ast.source(),
      comments: ast.comments(),
    }
  }

  fn to_comment(&self, comment: &NextComment) -> RspackComment<'a> {
    RspackComment {
      span: comment.span,
      kind: comment.kind,
      text: comment.text(self.source).unwrap_or(""),
    }
  }

  /// Comments attached to the token starting at `pos` (in source order).
  pub fn attached_to(&self, pos: u32) -> impl Iterator<Item = RspackComment<'a>> + '_ {
    let start = self.comments.partition_point(|c| c.attached_to < pos);
    let end = self.comments.partition_point(|c| c.attached_to <= pos);
    self.comments[start..end].iter().map(|c| self.to_comment(c))
  }

  /// Comments whose spans lie within `span` (in source order).
  pub fn in_range(&self, span: NextAstSpan) -> impl Iterator<Item = RspackComment<'a>> + '_ {
    let start = self.comments.partition_point(|c| c.span.start < span.start);
    let end = self.comments.partition_point(|c| c.span.end <= span.end);
    self.comments[start..end.max(start)]
      .iter()
      .map(|c| self.to_comment(c))
  }

  pub fn has_flag(&self, pos: u32, flag: &str) -> bool {
    let matches_flag = |line: &str| {
      line.len() == flag.len() + 5
        && (line.starts_with("#__") || line.starts_with("@__"))
        && line.ends_with("__")
        && flag == &line[3..line.len() - 2]
    };
    self.attached_to(pos).any(|comment| match comment.kind {
      NextCommentKind::Block => comment
        .text
        .lines()
        .any(|line| matches_flag(line.trim_start_matches(['*', ' ']).trim())),
      NextCommentKind::Line => matches_flag(comment.text.trim()),
    })
  }
}

pub fn get_swc_next_comments(
  comments: &RspackComments<'_>,
  range: NextAstSpan,
) -> Vec<(bool, String)> {
  comments
    .in_range(range)
    .map(|comment| {
      (
        matches!(comment.kind, NextCommentKind::Line),
        comment.text.to_owned(),
      )
    })
    .collect()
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
