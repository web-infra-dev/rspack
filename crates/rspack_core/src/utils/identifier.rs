use std::borrow::Cow;

use concat_string::concat_string;
use memchr::memchr_iter;
use rspack_paths::Utf8Path;
use rspack_sources::SourceMap;
use rspack_util::identifier::{make_paths_relative, push_absolute_to_request};
use swc_core::ecma::utils::is_valid_prop_ident;

use crate::BoxLoader;

pub fn to_module_export_name(name: &str) -> String {
  if is_valid_prop_ident(name) {
    name.into()
  } else {
    rspack_util::json_stringify_str(name)
  }
}

pub fn contextify(context: impl AsRef<Utf8Path>, request: &str) -> String {
  let context = context.as_ref().as_str();
  let mut result = String::with_capacity(request.len());
  let mut last = 0;

  for index in memchr_iter(b'!', request.as_bytes()) {
    push_absolute_to_request(context, &request[last..index], &mut result);
    result.push('!');
    last = index + 1;
  }

  push_absolute_to_request(context, &request[last..], &mut result);
  result
}

/// Converts a source path to a context-relative `webpack://` URL, preserving existing URLs.
///
/// `file://` URLs are converted too, so build-local paths don't leak into module hashes.
pub fn contextify_source_url(context: &str, source: &str) -> String {
  if let Some(path) = source.strip_prefix("file://").and_then(file_url_path) {
    return to_context_relative_url(context, &path);
  }
  if source.starts_with("webpack://")
    || source.starts_with("rspack://")
    || source.starts_with("data:")
    || source.starts_with("http:")
    || source.starts_with("https:")
  {
    return source.to_string();
  }
  to_context_relative_url(context, source)
}

fn to_context_relative_url(context: &str, path: &str) -> String {
  let mut result = String::with_capacity("webpack://".len() + context.len() + path.len());
  result.push_str("webpack://");
  result.push_str(&make_paths_relative(context, path));
  result
}

/// Returns the decoded path of a `file://` URL with an empty host (`file:///abs/path`).
/// URLs naming a host are left alone.
fn file_url_path(url_path: &str) -> Option<String> {
  if !url_path.starts_with('/') {
    return None;
  }
  let path = urlencoding::decode(url_path).ok()?;
  Some(strip_slash_before_drive(&path).to_string())
}

/// URLs write Windows paths as `/C:/path`; drop the leading slash so they read as absolute.
fn strip_slash_before_drive(path: &str) -> &str {
  match path.strip_prefix('/') {
    Some(rest) if is_windows_drive_path(rest) => rest,
    _ => path,
  }
}

fn is_windows_drive_path(path: &str) -> bool {
  let bytes = path.as_bytes();
  bytes.len() >= 3
    && bytes[0].is_ascii_alphabetic()
    && bytes[1] == b':'
    && matches!(bytes[2], b'/' | b'\\')
}

/// Matches absolute sources that override `sourceRoot` in `rspack_sources::helpers::get_source`.
fn is_absolute_source(source: &str) -> bool {
  if source.starts_with('/') {
    return true;
  }
  let Some((scheme, _)) = source.split_once(':') else {
    return false;
  };
  let mut chars = scheme.chars();
  matches!(chars.next(), Some(first) if first.is_ascii_alphabetic())
    && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

/// Removes context-dependent paths from a loader-provided source map.
pub fn contextify_source_map(context: &str, source_map: &mut SourceMap) {
  let source_root = source_map
    .source_root()
    .filter(|source_root| !source_root.is_empty());
  let sources: Vec<String> = source_map
    .sources()
    .iter()
    .map(|source| {
      let source = match source_root {
        Some(source_root) if !is_absolute_source(source) => {
          let separator = if source_root.ends_with('/') { "" } else { "/" };
          concat_string!(source_root, separator, source)
        }
        _ => return contextify_source_url(context, source),
      };
      contextify_source_url(context, &source)
    })
    .collect();
  source_map.set_file(Some("x".into()));
  source_map.set_source_root(None);
  source_map.set_sources(sources);
}

const fn ident_safe_table<const FIRST: bool>() -> [bool; 256] {
  let mut table = [false; 256];
  let mut i = 0;
  while i < 256 {
    let b = i as u8;
    table[i] = matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'$')
      || (FIRST && b == b'_')
      || (!FIRST && matches!(b, b'0'..=b'9'));
    i += 1;
  }
  table
}

static IDENT_FIRST_SAFE: [bool; 256] = ident_safe_table::<true>();
static IDENT_SAFE: [bool; 256] = ident_safe_table::<false>();

#[inline]
fn is_ident_first_safe(b: u8) -> bool {
  IDENT_FIRST_SAFE[b as usize]
}

#[inline]
fn is_ident_safe(b: u8) -> bool {
  IDENT_SAFE[b as usize]
}

#[inline]
pub fn to_identifier(v: &str) -> Cow<'_, str> {
  let mut buf = if v
    .as_bytes()
    .first()
    .is_none_or(|&b| is_ident_first_safe(b) || !is_ident_safe(b))
  {
    String::new()
  } else {
    "_".into()
  };

  if escape_identifier_impl(v, &mut buf) {
    if buf.is_empty() {
      Cow::Borrowed(v)
    } else {
      buf.push_str(v);
      Cow::Owned(buf)
    }
  } else {
    Cow::Owned(buf)
  }
}

// The escape implementation treats `_` as a replacement sentinel, but
// it is valid anywhere in an identifier.
pub(super) fn is_ascii_identifier(name: &str) -> bool {
  let Some((&first, rest)) = name.as_bytes().split_first() else {
    return false;
  };
  is_ident_first_safe(first) && rest.iter().all(|&b| is_ident_safe(b) || b == b'_')
}

pub fn to_identifier_with_escaped(v: String) -> String {
  match to_identifier_with_escaped_ref(&v) {
    Cow::Borrowed(_) => v,
    Cow::Owned(escaped) => escaped,
  }
}

pub(crate) fn to_identifier_with_escaped_ref(v: &str) -> Cow<'_, str> {
  // Skip the full escape for already valid JS identifiers (see #10760).
  if v.is_empty() || is_ascii_identifier(v) {
    return Cow::Borrowed(v);
  }

  // Defensive path: invalid characters anywhere in the input (e.g. JSON keys
  // like "!top" or "with space") need the full escape so we never emit bare
  // invalid characters into a JS identifier position.
  to_identifier(v)
}

pub fn escape_identifier(v: &str) -> Cow<'_, str> {
  let mut buf = String::new();
  if escape_identifier_impl(v, &mut buf) {
    Cow::Borrowed(v)
  } else {
    Cow::Owned(buf)
  }
}

fn escape_identifier_impl(v: &str, out: &mut String) -> bool {
  let vstr = v;
  let v = v.as_bytes();

  // hot path
  let Some(first_invalid) = v.iter().position(|&b| !is_ident_safe(b)) else {
    return true;
  };

  out.reserve(v.len());

  // # Safety
  //
  // `first_invalid` is either an ASCII byte offset or the first byte of a
  // non-ASCII character, so slicing before it stays on a UTF-8 boundary.
  out.push_str(&vstr[..first_invalid]);
  out.push('_');

  let start = first_invalid + 1;
  let mut pos = start;
  let mut is_safe = false;
  for i in start..v.len() {
    if is_ident_safe(v[i]) {
      if !is_safe {
        pos = i;
        is_safe = true;
      }
    } else {
      if is_safe {
        // # Safety
        //
        // `pos` and `i` are ASCII byte offsets because they are only assigned
        // while `is_ident_safe` is true.
        out.push_str(&vstr[pos..i]);
        out.push('_');
        is_safe = false;
      }
    }
  }

  if is_safe {
    // # Safety
    //
    // `pos` is an ASCII byte offset because it is only assigned while
    // `is_ident_safe` is true.
    let s = &vstr[pos..];
    out.push_str(s);
  }

  false
}

pub fn stringify_loaders_and_resource<'a>(
  loaders: &'a [BoxLoader],
  resource: &'a str,
) -> Cow<'a, str> {
  if !loaders.is_empty() {
    let mut s = String::new();
    for loader in loaders {
      let request = loader.request();
      if let Some((_type, ident)) = request.split_once('|') {
        s.push_str(ident);
      } else {
        s.push_str(&request);
      }
      s.push('!');
    }
    s.push_str(resource);
    Cow::Owned(s)
  } else {
    Cow::Borrowed(resource)
  }
}

#[test]
fn test_to_identifier() {
  assert_eq!(to_identifier("ident0"), "ident0");
  assert_eq!(to_identifier("0ident"), "_0ident");
  assert_eq!(to_identifier("/ident"), "_ident");
  assert_eq!(
    to_identifier("ident0_stable/src/core/iter//range.rs"),
    "ident0_stable_src_core_iter_range_rs"
  );
  assert_eq!(
    to_identifier("ident0_stable/src/core/iter//range.rs?"),
    "ident0_stable_src_core_iter_range_rs_"
  );
}

#[test]
fn test_to_identifier_with_escaped() {
  // Already-valid identifiers pass through unchanged.
  assert_eq!(to_identifier_with_escaped("ident0".into()), "ident0");
  assert_eq!(to_identifier_with_escaped("_top".into()), "_top");
  assert_eq!(to_identifier_with_escaped("$foo".into()), "$foo");

  // First-char-only fixups still work.
  assert_eq!(to_identifier_with_escaped("0ident".into()), "_0ident");

  // Invalid characters anywhere in the input are escaped — regression coverage
  // for JSON keys like "!top" / "with space" leaking into JS identifier positions.
  assert_eq!(to_identifier_with_escaped("!top".into()), "_top");
  assert_eq!(to_identifier_with_escaped("_!top".into()), "_top");
  assert_eq!(
    to_identifier_with_escaped("with space".into()),
    "with_space"
  );
  assert_eq!(to_identifier_with_escaped("a.b".into()), "a_b");
}

#[test]
fn test_contextify_preserves_loader_segments_and_queries() {
  assert_eq!(
    contextify(
      "/workspace/app",
      "/workspace/app/loaders/a.js!/workspace/app/src/index.js?foo=1"
    ),
    "./loaders/a.js!./src/index.js?foo=1"
  );
}

#[test]
fn test_contextify_preserves_empty_segments_and_regex_segments() {
  assert_eq!(
    contextify("/workspace/app", "!!/regexp/!/workspace/app/src/index.js"),
    "!!/regexp/!./src/index.js"
  );
}
