/*
  MIT License http://www.opensource.org/licenses/mit-license.php
  Author Natsu @xiaoxiaojx
*/

use std::{borrow::Cow, ops::Range, path::PathBuf, sync::Arc};

use futures::stream::{FuturesOrdered, StreamExt};
use once_cell::sync::Lazy;
use regex::Regex;
use rspack_fs::ReadableFileSystem;
use rspack_loader_runner::get_scheme;
use rspack_paths::{AssertUtf8, Utf8Path, Utf8PathBuf};
use rspack_sources::SourceMap;
use rspack_util::{
  base64,
  identifier::{split_resource, strip_zero_width_space_for_fragment},
  node_path::NodePath,
};
use rustc_hash::FxHashSet;

/// Source map extractor result
#[derive(Debug)]
pub struct ExtractSourceMapResult {
  pub source: String,
  pub source_map: Option<SourceMap>,
  pub file_dependencies: Option<FxHashSet<PathBuf>>,
}

pub(crate) struct SourceMapExtraction<'a> {
  /// A borrowed result is the entire input, unchanged.
  pub source: Cow<'a, str>,
  pub source_map: Option<SourceMap>,
  pub file_dependencies: Option<FxHashSet<PathBuf>>,
}

/// Source mapping URL information
#[derive(Debug, Default)]
pub struct SourceMappingURL {
  pub source_mapping_url: String,
  pub replacement_string: String,
}

static VALID_PROTOCOL_PATTERN: Lazy<Regex> =
  Lazy::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*:").expect("Invalid regex pattern"));
static SOURCE_MAPPING_URL_REGEX: Lazy<Regex> = Lazy::new(|| {
  Regex::new(r#"(?:/\*(?:\s*\r?\n(?://)?)?(?:\s*[#@]\s*sourceMappingURL\s*=\s*([^\s'"]*)\s*)\s*\*/|//(?:\s*[#@]\s*sourceMappingURL\s*=\s*([^\s'"]*)\s*))\s*"#).expect("Invalid regex pattern")
});
static URI_REGEX: Lazy<Regex> = Lazy::new(|| {
  Regex::new(r"^data:([^;,]+)?((?:;[^;,]+)*?)(?:;(base64)?)?,(.*)$").expect("Invalid regex pattern")
});

/// Extract source mapping URL from code comments
pub fn get_source_mapping_url(code: &str) -> SourceMappingURL {
  let Some((url, range)) = get_source_mapping_url_with_range(code) else {
    return SourceMappingURL::default();
  };
  SourceMappingURL {
    source_mapping_url: url.into_owned(),
    replacement_string: code[range].to_owned(),
  }
}

fn get_source_mapping_url_with_range(code: &str) -> Option<(Cow<'_, str>, Range<usize>)> {
  let range = trailing_source_mapping_url_range(code)?;
  let captures = SOURCE_MAPPING_URL_REGEX
    .captures(code[range.clone()].trim_end_matches(is_source_map_whitespace))?;
  let url = captures.get(1).or_else(|| captures.get(2))?.as_str();
  Some((
    urlencoding::decode(url).unwrap_or(Cow::Borrowed(url)),
    range,
  ))
}

fn trailing_source_mapping_url_range(code: &str) -> Option<Range<usize>> {
  // ECMA-426 JavaScriptExtractSourceMapURL (without parsing): examine only
  // trailing comment lines, stopping at code or ambiguous literal delimiters.
  // Keep block comments as an extension for existing JavaScript/CSS callers.
  // Borrow slices rather than collecting lines or parsing the entire source.
  let mut end = code.len();
  while end > 0 {
    let content_end = code[..end].trim_end_matches(is_source_map_whitespace).len();
    if content_end == 0 {
      return None;
    }
    let line_start = code[..content_end]
      .rfind(['\n', '\r', '\u{2028}', '\u{2029}'])
      .map_or(0, |position| {
        position
          + code[position..]
            .chars()
            .next()
            .expect("line terminator")
            .len_utf8()
      });
    let line = code[line_start..content_end].trim_start_matches(is_source_map_whitespace);
    let start = content_end - line.len();
    let (comment_start, comment_end) = if let Some(comment) = line.strip_prefix("//") {
      if comment.contains(['\'', '"', '`']) || comment.contains("*/") {
        return None;
      }
      (start, content_end)
    } else if code[..content_end].ends_with("*/") {
      let block_start = code[..content_end - 2].rfind("/*")?;
      let body = &code[block_start + 2..content_end - 2];
      // The first terminator closes the block. A later `*/` may instead be
      // executable code (for example a regex), which must stop the tail scan.
      if body.contains("*/") || body.contains(['\'', '"', '`']) {
        return None;
      }
      // Block comments do not nest: the nearest opener can be comment text.
      // Stop at this ambiguity rather than removing an inner directive and
      // leaving an unterminated outer comment. Only borrow the delimiter suffix.
      let prefix = &code[..block_start];
      let boundary = prefix.rfind("*/").map_or(0, |position| position + 2);
      if prefix[boundary..].contains("/*") {
        return None;
      }
      (block_start, content_end)
    } else {
      return None;
    };
    let comment = &code[comment_start..comment_end];
    if let Some(matched) = SOURCE_MAPPING_URL_REGEX.find(comment)
      && matched.start() == 0
      && matched.end() == comment.len()
    {
      return Some(comment_start..end);
    }
    end = comment_start;
  }
  None
}

fn is_source_map_whitespace(c: char) -> bool {
  // ECMAScript WhiteSpace (including all Unicode Space_Separator characters)
  // and LineTerminator, rather than Rust's broader Unicode White_Space set.
  matches!(
    c,
    '\t' | '\u{000b}' | '\u{000c}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
      ..='\u{200a}'
        | '\u{202f}'
        | '\u{205f}'
        | '\u{3000}'
        | '\u{feff}'
        | '\n'
        | '\r'
        | '\u{2028}'
        | '\u{2029}'
  )
}

/// Check if value is a URL
fn is_url(value: &str) -> bool {
  VALID_PROTOCOL_PATTERN.is_match(value) && !Utf8Path::new(value).node_is_absolute_win32()
}

fn is_absolute(path: &Utf8Path) -> bool {
  path.node_is_absolute_posix() || path.node_is_absolute_win32()
}

/// Decode data URI
fn decode_data_uri(uri: &str) -> Result<String, &'static str> {
  // data URL scheme: "data:text/javascript;charset=utf-8;base64,some-string"
  // http://www.ietf.org/rfc/rfc2397.txt
  let captures = URI_REGEX.captures(uri).ok_or("invalid data URL syntax")?;
  let is_base64 = captures.get(3).is_some();
  let body = &captures[4];

  if is_base64 {
    let bytes = base64::decode_to_vec(body).map_err(|_| "invalid Base64 data")?;
    return String::from_utf8(bytes).map_err(|_| "decoded content is not valid UTF-8");
  }

  // CSS allows to use `data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg"><rect width="100%" height="100%" style="stroke: rgb(223,224,225); stroke-width: 2px; fill: none; stroke-dasharray: 6px 3px" /></svg>`
  // so we return original body if we can't `decodeURIComponent`
  match urlencoding::decode(body) {
    Ok(decoded) => Ok(decoded.into_owned()),
    Err(_) => Ok(body.to_string()),
  }
}

/// Fetch source content from data URL
fn fetch_from_data_url(source_url: &str, owner: &str) -> Result<String, String> {
  decode_data_uri(source_url).map_err(|reason| {
    if get_scheme(owner).is_data() {
      format!("Failed to decode source map data URL in an inline module: {reason}")
    } else {
      let name = Utf8Path::new(owner).file_name().unwrap_or(owner);
      format!("Failed to decode source map data URL in '{name}': {reason}")
    }
  })
}

/// Get absolute path for source file using Node.js logic
fn get_absolute_path(context: &Utf8Path, request: &str, source_root: Option<&str>) -> Utf8PathBuf {
  let path = if let Some(source_root) = source_root {
    let source_root_path = Utf8Path::new(source_root);
    if is_absolute(source_root_path) {
      source_root_path.join(request)
    } else {
      context.join(source_root).join(request)
    }
  } else {
    context.join(request)
  };
  path.node_normalize()
}

/// Fetch source content from file system
async fn fetch_from_filesystem(
  fs: &Arc<dyn ReadableFileSystem>,
  source_url: &str,
) -> Result<(String, Option<String>), String> {
  if is_url(source_url) {
    return Ok((source_url.to_string(), None));
  }

  let path = PathBuf::from(source_url);
  fs.read_to_string(&path.assert_utf8())
    .await
    .map(|content| (source_url.to_string(), Some(content)))
    .map_err(|err| format!("Failed to read '{source_url}' while loading the source map: {err}"))
}

/// Fetch from multiple possible file paths
async fn fetch_paths_from_filesystem(
  fs: &Arc<dyn ReadableFileSystem>,
  possible_requests: &[String],
) -> Result<(String, Option<String>), String> {
  let mut errors_accumulator = String::new();

  // Use iteration instead of recursion to avoid Box::pin and dynamic dispatch overhead
  for (i, request) in possible_requests.iter().enumerate() {
    match fetch_from_filesystem(fs, request).await {
      Ok(result) => return Ok(result),
      Err(error) => {
        if i > 0 {
          errors_accumulator.push_str("\n\n");
        }
        errors_accumulator.push_str(&error);
      }
    }
  }

  Err(errors_accumulator)
}

/// Fetch source content from URL
async fn fetch_from_url(
  fs: &Arc<dyn ReadableFileSystem>,
  context: &Utf8Path,
  owner: &str,
  url: &str,
  source_root: Option<&str>,
  skip_reading: bool,
) -> Result<(String, Option<String>), String> {
  // 1. It's an absolute url and it is not `windows` path like `C:\dir\file`
  if is_url(url) {
    if url.starts_with("data:") {
      if skip_reading {
        return Ok((String::new(), None));
      }

      let source_content = fetch_from_data_url(url, owner)?;
      return Ok((String::new(), Some(source_content)));
    }

    if skip_reading {
      return Ok((url.to_string(), None));
    }

    if url.starts_with("file:") {
      // Handle file:// URLs
      let path_from_url = url.strip_prefix("file://").unwrap_or(url);
      let source_url = PathBuf::from(path_from_url).to_string_lossy().into_owned();
      return fetch_from_filesystem(fs, &source_url).await;
    }

    return Err(format!(
      "Failed to parse source map: '{url}' URL is not supported"
    ));
  }

  // 2. It's a scheme-relative
  if url.starts_with("//") {
    return Err(format!(
      "Failed to parse source map: '{url}' URL is not supported"
    ));
  }

  // 3. Absolute path
  if is_absolute(Utf8Path::new(url)) {
    let source_url = Utf8Path::new(url).node_normalize().to_string();

    if !skip_reading {
      let mut possible_requests = Vec::with_capacity(2);
      possible_requests.push(source_url.clone());

      if let Some(stripped) = url.strip_prefix('/') {
        let absolute_path = get_absolute_path(context, stripped, source_root);
        possible_requests.push(absolute_path.to_string());
      }

      return fetch_paths_from_filesystem(fs, &possible_requests).await;
    }

    return Ok((source_url, None));
  }

  // 4. Relative path
  let source_url = get_absolute_path(context, url, source_root);
  let source_url_str = source_url.to_string();

  if !skip_reading {
    return fetch_from_filesystem(fs, &source_url_str).await;
  }

  Ok((source_url_str, None))
}

/// Extract source map from code content
pub async fn extract_source_map(
  fs: Arc<dyn ReadableFileSystem>,
  input: &str,
  resource_path: &str,
) -> Result<ExtractSourceMapResult, String> {
  let result = extract_source_map_cow(fs, Cow::Borrowed(input), resource_path).await?;
  Ok(ExtractSourceMapResult {
    source: result.source.into_owned(),
    source_map: result.source_map,
    file_dependencies: result.file_dependencies,
  })
}

pub(crate) async fn extract_source_map_cow<'a>(
  fs: Arc<dyn ReadableFileSystem>,
  mut input: Cow<'a, str>,
  resource_path: &str,
) -> Result<SourceMapExtraction<'a>, String> {
  let Some((source_mapping_url, replacement_range)) =
    get_source_mapping_url_with_range(&input).filter(|(url, _)| !url.is_empty())
  else {
    return Ok(SourceMapExtraction {
      source: input,
      source_map: None,
      file_dependencies: None,
    });
  };

  let base_context = Utf8Path::new(resource_path)
    .parent()
    .ok_or_else(|| "Invalid resource path".to_string())?;

  let (module_path, ..) = split_resource(resource_path);
  let module_path = strip_zero_width_space_for_fragment(module_path);
  let (source_url, source_content) = fetch_from_url(
    &fs,
    base_context,
    &module_path,
    &source_mapping_url,
    None,
    false,
  )
  .await?;

  let content = match source_content.as_deref() {
    Some(c) => c.trim_start_matches(")]}'"),
    None => {
      return Ok(SourceMapExtraction {
        source: input,
        source_map: None,
        file_dependencies: if source_url.is_empty() {
          None
        } else {
          let mut set = FxHashSet::default();
          set.insert(PathBuf::from(source_url));
          Some(set)
        },
      });
    }
  };

  // Create SourceMap directly from JSON
  let mut source_map = SourceMap::from_json(content.to_string()).map_err(|e| {
    if source_url.is_empty() {
      format!("Failed to parse source map: {e}")
    } else {
      format!("Failed to parse source map '{source_url}': {e}")
    }
  })?;

  let (context, owner) = if source_url.is_empty() {
    (base_context, module_path.as_ref())
  } else {
    (
      Utf8Path::new(&source_url).parent().unwrap_or(base_context),
      source_url.as_str(),
    )
  };

  let mut resolved_sources = Vec::new();
  let mut file_dependencies = if source_url.is_empty() {
    None
  } else {
    let mut set = FxHashSet::default();
    set.insert(PathBuf::from(&source_url));
    Some(set)
  };

  // Get sources from SourceMap and take ownership
  let sources = source_map
    .sources()
    .iter()
    .map(|source| source.to_string())
    .collect::<Vec<_>>();
  let source_root = source_map.source_root().map(|s| s.to_string());

  // Pre-collect all source content to avoid borrowing issues
  let source_contents = (0..sources.len())
    .map(|i| source_map.get_source_content(i).cloned())
    .collect::<Vec<_>>();

  // Process sources in parallel using FuturesOrdered to maintain order
  let mut futures = FuturesOrdered::new();

  // Use zip to consume both vectors without extra cloning
  for (source, original_content) in sources.into_iter().zip(source_contents) {
    let skip_reading = original_content.is_some();
    let source_root = source_root.clone();
    let context = context.to_path_buf();

    let fs = fs.clone();
    futures.push_back(async move {
      let result = fetch_from_url(
        &fs,
        &context,
        owner,
        &source,
        source_root.as_deref(),
        skip_reading,
      )
      .await;
      (original_content, skip_reading, result)
    });
  }

  // Collect results in order
  while let Some((original_content, skip_reading, result)) = futures.next().await {
    let (source_url_result, source_content_result) = result?;

    let final_content = if skip_reading {
      original_content
    } else {
      source_content_result.map(Into::into)
    };

    if !skip_reading && !source_url_result.is_empty() && !is_url(&source_url_result) {
      if let Some(ref mut deps) = file_dependencies {
        deps.insert(PathBuf::from(&source_url_result));
      } else {
        let mut set = FxHashSet::default();
        set.insert(PathBuf::from(&source_url_result));
        file_dependencies = Some(set);
      }
    }

    resolved_sources.push((source_url_result, final_content));
  }

  // Build the final SourceMap using setter methods - consume resolved_sources to avoid cloning
  let (sources_vec, sources_content_vec): (Vec<String>, Vec<_>) =
    resolved_sources.into_iter().unzip();

  source_map.set_sources(sources_vec);
  source_map.set_sources_content(sources_content_vec);

  // Remove source_root as per original logic
  source_map.set_source_root(None);

  input.to_mut().replace_range(replacement_range, "");

  Ok(SourceMapExtraction {
    source: input,
    source_map: Some(source_map),
    file_dependencies,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn test_get_source_mapping_url() {
    // Test cases based on expected results from extractSourceMap.unittest.js.snap
    let test_cases = vec![
      (
        "/*#sourceMappingURL=absolute-sourceRoot-source-map.map*/",
        "absolute-sourceRoot-source-map.map",
      ),
      (
        "/*  #sourceMappingURL=absolute-sourceRoot-source-map.map  */",
        "absolute-sourceRoot-source-map.map",
      ),
      (
        "//#sourceMappingURL=absolute-sourceRoot-source-map.map",
        "absolute-sourceRoot-source-map.map",
      ),
      (
        "//@sourceMappingURL=absolute-sourceRoot-source-map.map",
        "absolute-sourceRoot-source-map.map",
      ),
      (
        " //  #sourceMappingURL=absolute-sourceRoot-source-map.map",
        "absolute-sourceRoot-source-map.map",
      ),
      (
        " //  #  sourceMappingURL  =   absolute-sourceRoot-source-map.map  ",
        "absolute-sourceRoot-source-map.map",
      ),
      (
        "// #sourceMappingURL = http://hello.com/external-source-map2.map",
        "http://hello.com/external-source-map2.map",
      ),
      (
        "// #sourceMappingURL = //hello.com/external-source-map2.map",
        "//hello.com/external-source-map2.map",
      ),
      (
        "// @sourceMappingURL=data:application/source-map;base64,eyJ2ZXJzaW9uIjozLCJmaWxlIjoiaW5saW5lLXNvdXJjZS1tYXAuanMiLCJzb3VyY2VzIjpbImlubGluZS1zb3VyY2UtbWFwLnR4dCJdLCJzb3VyY2VzQ29udGVudCI6WyJ3aXRoIFNvdXJjZU1hcCJdLCJtYXBwaW5ncyI6IkFBQUEifQ==",
        "data:application/source-map;base64,eyJ2ZXJzaW9uIjozLCJmaWxlIjoiaW5saW5lLXNvdXJjZS1tYXAuanMiLCJzb3VyY2VzIjpbImlubGluZS1zb3VyY2UtbWFwLnR4dCJdLCJzb3VyY2VzQ29udGVudCI6WyJ3aXRoIFNvdXJjZU1hcCJdLCJtYXBwaW5ncyI6IkFBQUEifQ==",
      ),
      (
        r#"
        with SourceMap

        // #sourceMappingURL = /sample-source-map.map
        // comment
        "#,
        "/sample-source-map.map",
      ),
      (
        r#"
        with SourceMap
        // #sourceMappingURL = /sample-source-map-1.map
        // #sourceMappingURL = /sample-source-map-2.map
        // #sourceMappingURL = /sample-source-map-last.map
        // comment
        "#,
        "/sample-source-map-last.map",
      ),
      // JavaScript code snippet with variable reference, expected to return empty string
      (
        r#""
        /*# sourceMappingURL=data:application/json;base64,"+btoa(unescape(encodeURIComponent(JSON.stringify(sourceMap))))+" */";"#,
        "",
      ),
      // Ambiguous quoted comment is rejected by the non-parsing extraction guard.
      (
        r#"// # sourceMappingURL=data:application/json;base64,"+btoa(unescape(encodeURIComponent(JSON.stringify(sourceMap))))+"'"#,
        "",
      ),
      // JavaScript code snippet with variable reference, expected to return empty string
      (
        r#"anInvalidDirective = "
/*# sourceMappingURL=data:application/json;base64,"+btoa(unescape(encodeURIComponent(JSON.stringify(sourceMap))))+" */";"#,
        "",
      ),
    ];

    for (input, expected) in test_cases {
      let result = get_source_mapping_url(input);
      assert_eq!(
        result.source_mapping_url, expected,
        "Failed for input: {input}"
      );
    }
  }

  #[test]
  fn test_get_source_mapping_url_empty_cases() {
    // Test cases without sourceMappingURL
    let cases = vec![
      "const foo = 'bar';",
      "// This is a regular comment",
      "/* Multi-line\n   comment\n   without sourceMappingURL */",
      "",
    ];

    for case in cases {
      let result = get_source_mapping_url(case);
      assert!(result.source_mapping_url.is_empty());
      assert!(result.replacement_string.is_empty());
    }
  }
  #[tokio::test]
  async fn test_extract_source_map_normalization() {
    let context = Utf8Path::new("/context");

    // Test get_absolute_path normalization
    let path = get_absolute_path(context, "../foo.js", None);
    assert_eq!(path.as_str(), "/foo.js");

    let path = get_absolute_path(context, "a/../../b/c.js", None);
    assert_eq!(path.as_str(), "/b/c.js");

    // Test fetch_from_url normalization for absolute paths
    let fs: Arc<dyn ReadableFileSystem> = Arc::new(rspack_fs::MemoryFileSystem::default());

    let (path, _) = fetch_from_url(&fs, context, "index.js", "/a/b/../c.js", None, true)
      .await
      .unwrap();
    assert_eq!(path, "/a/c.js");
  }
}
