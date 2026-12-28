use std::borrow::Cow;

use cow_utils::CowUtils;

#[inline]
pub(crate) fn escape_comment(content: &str) -> Cow<'_, str> {
  content.cow_replace("*/", "* /")
}

#[inline]
pub(crate) fn render_comment(content: &str, prefix: &str, suffix: &str) -> String {
  if content.is_empty() {
    return String::new();
  }

  let escaped = escape_comment(content);
  [prefix, &escaped, suffix].concat()
}

#[inline]
pub fn to_comment(content: &str) -> String {
  render_comment(content, "/*! ", " */")
}

#[inline]
pub fn to_comment_with_nl(content: &str) -> String {
  render_comment(content, "/*! ", " */\n")
}

#[inline]
pub fn to_normal_comment(content: &str) -> String {
  render_comment(content, "/* ", " */")
}
