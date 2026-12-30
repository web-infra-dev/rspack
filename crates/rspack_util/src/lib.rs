#![feature(portable_simd)]

mod concat_string;
mod merge;

pub mod asset_condition;
pub mod base64;
pub mod comparators;
#[cfg(feature = "debug_tool")]
pub mod debug_tool;
pub mod ext;
pub mod fx_hash;
pub mod identifier;
pub mod itoa;
pub mod location;
pub mod node_path;
pub mod number_hash;
pub mod placeholder;
pub mod queue;
pub mod ryu_js;
pub mod size;
pub mod source_map;
pub mod span;
pub mod streaming_matcher;
pub mod swc;
pub mod test;
pub mod time;
pub mod tracing_preset;

use std::{future::Future, sync::LazyLock};

pub use merge::{MergeFrom, merge_from_optional_with};
use regex::Regex;
#[cfg(allocative)]
pub use rspack_allocative;
pub use rspack_sort as sort;
pub use span::SpanExt;
pub use time::current_time;

pub async fn try_any<T, Fut, F, E>(it: impl IntoIterator<Item = T>, f: F) -> Result<bool, E>
where
  Fut: Future<Output = Result<bool, E>>,
  F: Fn(T) -> Fut,
{
  let it = it.into_iter();
  for i in it {
    if f(i).await? {
      return Ok(true);
    }
  }
  Ok(false)
}

pub async fn try_all<T, Fut, F, E>(it: impl IntoIterator<Item = T>, f: F) -> Result<bool, E>
where
  Fut: Future<Output = Result<bool, E>>,
  F: Fn(T) -> Fut,
{
  let it = it.into_iter();
  for i in it {
    if !(f(i).await?) {
      return Ok(false);
    }
  }
  Ok(true)
}

pub fn json_stringify<T: ?Sized + serde::Serialize + std::fmt::Debug>(v: &T) -> String {
  simd_json::to_string(v).unwrap_or_else(|e| panic!("{e}: {v:?} should able to json stringify"))
}

pub fn json_stringify_pretty<T: ?Sized + serde::Serialize + std::fmt::Debug>(v: &T) -> String {
  serde_json::to_string_pretty(v)
    .unwrap_or_else(|e| panic!("{e}: {v:?} should able to json stringify"))
}

/// JSON-stringify a string value using SIMD-accelerated escaping.
///
/// This is a faster alternative to `simd_json::to_string(s)` for `&str` inputs.
/// The output includes surrounding double quotes, e.g. `json_stringify_str("hello")` returns `"\"hello\""`.
#[inline]
pub fn json_stringify_str(s: &str) -> String {
  json_escape_simd::escape(s)
}

/// Append a quoted and escaped JSON string to an existing byte buffer.
#[inline]
pub fn json_stringify_str_into(s: &str, buf: &mut Vec<u8>) {
  json_escape_simd::escape_into(s, buf);
}

/// Serialize a slice of strings as a JSON array, escaping directly into one buffer.
pub fn json_stringify_str_array(values: &[impl AsRef<str>]) -> String {
  let mut buf = Vec::with_capacity(128);
  buf.push(b'[');
  if let Some((first, rest)) = values.split_first() {
    json_stringify_str_into(first.as_ref(), &mut buf);
    for value in rest {
      buf.push(b',');
      json_stringify_str_into(value.as_ref(), &mut buf);
    }
  }
  buf.push(b']');
  // SAFETY: `json_stringify_str_into` appends valid UTF-8 JSON strings.
  // The only other bytes we write are ASCII brackets and commas.
  unsafe { String::from_utf8_unchecked(buf) }
}

/// Parse a string as a valid non-negative chunk/module ID suitable for rendering
/// as a JS number literal (no leading zeros except "0" itself, and within
/// `u32::MAX`).
pub fn numeric_id_value(s: &str) -> Option<u32> {
  if s.is_empty() {
    return None;
  }
  let bytes = s.as_bytes();
  // Reject leading zeros (e.g. "01") but allow "0"
  if bytes.len() > 1 && bytes[0] == b'0' {
    return None;
  }
  if !bytes.iter().all(|b| b.is_ascii_digit()) {
    return None;
  }
  s.parse::<u32>().ok()
}

static QUOTE_META_REG: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"[-\[\]\\/{}()*+?.^$|]").expect("Failed to initialize QUOTE_META_REG")
});

/// Escape special regex characters in a string
pub fn quote_meta(str: &str) -> String {
  QUOTE_META_REG.replace_all(str, "\\$0").to_string()
}

#[cfg(test)]
mod tests {
  use super::numeric_id_value;

  #[test]
  fn numeric_id_detection_covers_edge_cases() {
    assert_eq!(numeric_id_value(""), None);
    assert_eq!(numeric_id_value("0"), Some(0));
    assert_eq!(numeric_id_value("903"), Some(903));
    assert_eq!(numeric_id_value("01"), None);
    assert_eq!(numeric_id_value("1a"), None);
    assert_eq!(numeric_id_value("main"), None);
    assert_eq!(numeric_id_value("4294967295"), Some(u32::MAX));
    // Exceeds u32::MAX
    assert_eq!(numeric_id_value("4294967296"), None);
    // Way too large
    assert_eq!(numeric_id_value("123456789012345678901234567890"), None);
  }
}
