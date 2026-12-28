#[cfg(feature = "plugin")]
pub mod runtime;
#[cfg(feature = "plugin")]
mod wasi;

use rspack_intern::Atom;
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::{
  Ast, AstNode, BigIntLiteral, CommentKind as NextCommentKind, Expr, ExprData, IdentifierName,
  NumericLiteral, PrivateIdentifier, PropertyKey, PropertyKeyData, Span as NextAstSpan,
  StringLiteral, SubRange,
};
use swc_next_ecma_parser::{Token, TokenTag};
use swc_next_ecma_semantic::{AnalyzeOptions, AstBorrow, SemanticReturn, analyze};

pub fn analyze_swc_next<'a, A: AstBorrow<'a>>(
  ast: A,
  options: AnalyzeOptions,
) -> SemanticReturn<'a, A> {
  // Deep binary expressions can exhaust the native debug-build thread stack.
  #[cfg(all(debug_assertions, not(target_family = "wasm")))]
  {
    stacker::maybe_grow(2 * 1024 * 1024, 8 * 1024 * 1024, || analyze(ast, options))
  }
  #[cfg(any(not(debug_assertions), target_family = "wasm"))]
  analyze(ast, options)
}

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
  pub fn from_ast(ast: &'a Ast<'a>, tokens: &[Token]) -> Self {
    let source = ast.source();
    let mut comments = Self::default();
    let mut tokens = tokens.iter().copied().peekable();
    let mut previous_token = None;
    let mut previous_comment_end = 0;
    let mut line_break = false;
    for comment in ast.comments() {
      while let Some(token) =
        tokens.next_if(|token| token.tag() != TokenTag::Eof && token.end() <= comment.span.start)
      {
        previous_token = Some(token);
        line_break = false;
      }
      let gap_start = previous_token.map_or(previous_comment_end, |token| {
        previous_comment_end.max(token.end() as usize)
      });
      line_break |= source[gap_start..comment.span.start as usize].contains(LINE_TERMINATORS);

      let value = ast.get_utf8(comment.value(source.as_bytes()));
      let item = RspackComment {
        span: comment.span,
        kind: comment.kind,
        text: value,
      };
      // SWC Next now attaches comments to the next token. Recover the
      // previous lexer’s trailing attachments for annotations and magic comments.
      let trailing_token = previous_token.filter(|token| {
        comment.attached_to as usize == source.len()
          || !line_break && can_have_trailing_comment(token.tag(), item, source)
      });
      let (map, offset) = if let Some(token) = trailing_token {
        (&mut comments.trailing, token.end())
      } else {
        (&mut comments.leading, comment.attached_to)
      };
      map
        .entry(offset)
        .and_modify(|list| match list {
          CommentList::One(first) => {
            let mut items = Vec::with_capacity(4);
            items.extend([*first, item]);
            *list = CommentList::Many(items);
          }
          CommentList::Many(items) => items.push(item),
        })
        .or_insert(CommentList::One(item));
      line_break |= item.text.contains(LINE_TERMINATORS);
      previous_comment_end = comment.span.end as usize;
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

const LINE_TERMINATORS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

fn can_have_trailing_comment(tag: TokenTag, comment: RspackComment<'_>, source: &str) -> bool {
  match comment.kind {
    NextCommentKind::Line => !tag.is_binary_operator() && !tag.is_logical_operator(),
    NextCommentKind::Block => {
      source.as_bytes().get(comment.span.end as usize) == Some(&b';')
        || tag.is_numeric_literal()
        || matches!(
          tag,
          TokenTag::StringLiteral
            | TokenTag::RegexLiteral
            | TokenTag::NoSubstitutionTemplate
            | TokenTag::TemplateHead
            | TokenTag::TemplateMiddle
            | TokenTag::TemplateTail
            | TokenTag::LeftBrace
            | TokenTag::RightBrace
            | TokenTag::Semicolon
            | TokenTag::Identifier
            | TokenTag::JsxIdentifier
            | TokenTag::JsxText
        )
    }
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
