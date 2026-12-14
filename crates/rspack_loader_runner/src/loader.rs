use std::{
  borrow::Cow,
  fmt::Display,
  ops::Deref,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
};

use async_trait::async_trait;
use derive_more::Debug;
use rspack_cacheable::cacheable_dyn;
use rspack_error::Result;
use rspack_hash::RspackHasher;
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf};
use rspack_util::identifier::{split_resource, strip_zero_width_space_for_fragment};

use super::{Content, LoaderCacheMetadata, LoaderContext, LoaderFilter, LoaderMetadata};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderExecutionKind {
  Native,
  JavaScript { parallel: bool },
}

impl LoaderExecutionKind {
  #[inline]
  pub fn is_native(self) -> bool {
    matches!(self, Self::Native)
  }

  #[inline]
  pub fn is_javascript(self) -> bool {
    matches!(self, Self::JavaScript { .. })
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoaderRequest<'a> {
  /// A loader resolved to an absolute filesystem path (e.g. a JS loader).
  File {
    path: &'a InternedPath,
    query: Option<&'a str>,
  },
  /// A builtin loader identified by a `builtin:*` name and optional query.
  Builtin {
    name: &'a str,
    query: Option<&'a str>,
  },
}

impl<'a> LoaderRequest<'a> {
  /// Matches a builtin loader request of the form `<name>` or `<name>?<query>`.
  #[inline]
  pub fn parse_builtin(request: &'a str, name: &'a str) -> Option<Self> {
    let rest = request.strip_prefix(name)?;
    if rest.is_empty() {
      Some(Self::Builtin { name, query: None })
    } else if rest.starts_with('?') {
      Some(Self::Builtin {
        name,
        query: Some(rest),
      })
    } else {
      None
    }
  }

  /// Returns the loader path or builtin name without any query string.
  #[inline]
  pub fn path(&self) -> &'a str {
    match self {
      Self::File { path, .. } => path.as_str(),
      Self::Builtin { name, .. } => name,
    }
  }

  /// Returns the filesystem path when this loader is backed by a file on disk.
  #[inline]
  pub fn file_path(&self) -> Option<&'a InternedPath> {
    match self {
      Self::File { path, .. } => Some(path),
      Self::Builtin { .. } => None,
    }
  }

  /// Returns the optional query string (including the leading `?`).
  #[inline]
  pub fn query(&self) -> Option<&'a str> {
    match self {
      Self::File { query, .. } | Self::Builtin { query, .. } => *query,
    }
  }

  /// Formats this loader request as a string.
  #[inline]
  pub fn to_str(&self) -> Cow<'a, str> {
    match (self.path(), self.query()) {
      (head, None) => Cow::Borrowed(head),
      (head, Some(query)) => {
        let mut s = String::with_capacity(head.len() + query.len());
        self.write_to(&mut s);
        Cow::Owned(s)
      }
    }
  }

  /// Appends the formatted loader request into `out`.
  #[inline]
  pub fn write_to(&self, out: &mut String) {
    self.write_with_path(out, |path, out| out.push_str(path.as_str()));
  }

  /// Appends the loader request into `out`, formatting filesystem paths through `format_path`.
  #[inline]
  pub fn write_with_path(
    &self,
    out: &mut String,
    format_path: impl FnOnce(&InternedPath, &mut String),
  ) {
    match self {
      Self::File { path, .. } => format_path(path, out),
      Self::Builtin { name, .. } => out.push_str(name),
    }
    if let Some(query) = self.query() {
      out.push_str(query);
    }
  }
}

impl Display for LoaderRequest<'_> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.path())?;
    if let Some(query) = self.query() {
      f.write_str(query)?;
    }
    Ok(())
  }
}

#[derive(Debug)]
pub struct LoaderItem<Context: Send> {
  #[debug("{}", loader.request())]
  loader: Arc<dyn Loader<Context>>,
  /// Data shared between pitching and normal
  data: serde_json::Value,
  metadata: Option<Arc<LoaderMetadata>>,
  execution_kind: LoaderExecutionKind,
  pitch_executed: AtomicBool,
  normal_executed: AtomicBool,
  filter_matched: AtomicBool,
  /// Whether loader was called with [LoaderContext::finish_with].
  ///
  /// Indicates that the loader has finished its work,
  /// otherwise loader runner will reset [`LoaderContext::content`], [`LoaderContext::source_map`], [`LoaderContext::additional_data`].
  ///
  /// This flag is used to align with webpack's behavior:
  /// If nothing is modified in the loader, the loader will reset the content, source map, and additional data.
  finish_called: AtomicBool,
}

impl<C: Send> LoaderItem<C> {
  #[inline]
  pub fn execution_kind(&self) -> LoaderExecutionKind {
    self.execution_kind
  }

  pub fn loader(&self) -> &Arc<dyn Loader<C>> {
    &self.loader
  }

  #[inline]
  pub fn request(&self) -> LoaderRequest<'_> {
    self.loader.request()
  }

  #[inline]
  pub fn path(&self) -> &Utf8Path {
    Utf8Path::new(self.loader.request().path())
  }

  // Native loader consumers and the cache etag use the resource-style
  // query. The JS loader descriptor receives the full request verbatim.
  #[inline]
  pub fn query(&self) -> Option<Cow<'_, str>> {
    let query = self.loader.request().query()?;
    let (_, query, _) = split_resource(query);
    query.map(strip_zero_width_space_for_fragment)
  }

  #[inline]
  pub fn r#type(&self) -> &str {
    self.loader.r#type().unwrap_or("")
  }

  #[inline]
  pub fn cache(&self) -> bool {
    self.cache_metadata().is_some()
  }

  #[inline]
  pub fn cache_metadata(&self) -> Option<&LoaderCacheMetadata> {
    self
      .metadata
      .as_deref()
      .and_then(|metadata| metadata.cache.as_ref())
  }

  #[inline]
  pub fn cache_version(&self) -> &str {
    self
      .cache_metadata()
      .map_or("", |cache| cache.cache_version.as_str())
  }

  #[inline]
  pub fn data(&self) -> &serde_json::Value {
    &self.data
  }

  #[inline]
  #[doc(hidden)]
  pub fn set_data(&mut self, data: serde_json::Value) {
    self.data = data;
  }

  #[inline]
  #[doc(hidden)]
  pub fn pitch_executed(&self) -> bool {
    self.pitch_executed.load(Ordering::Relaxed)
  }

  #[inline]
  pub fn normal_executed(&self) -> bool {
    self.normal_executed.load(Ordering::Relaxed)
  }

  #[inline]
  pub fn filter(&self) -> Option<&LoaderFilter> {
    self
      .metadata
      .as_deref()
      .and_then(|metadata| metadata.filter.as_ref())
  }

  #[inline]
  pub fn parallel(&self) -> bool {
    self
      .metadata
      .as_deref()
      .is_some_and(|metadata| metadata.parallel)
  }

  #[inline]
  pub fn filter_matched(&self) -> bool {
    self.filter().is_some() && self.filter_matched.load(Ordering::Relaxed)
  }

  #[inline]
  pub fn should_skip_normal(&self, content: Option<&Content>) -> bool {
    let Some(filter) = self.filter() else {
      return false;
    };
    if self.filter_matched.load(Ordering::Relaxed) {
      return false;
    }
    let Some(content) = content else {
      return false;
    };
    let content = match content {
      Content::String(content) => content.as_str(),
      Content::Buffer(content) => {
        let Ok(content) = simdutf8::basic::from_utf8(content) else {
          return false;
        };
        // Match the JS filter's TextDecoder view of a UTF-8 buffer.
        content.strip_prefix('\u{feff}').unwrap_or(content)
      }
    };
    let matched = filter.matches(content);
    if matched {
      self.filter_matched.store(true, Ordering::Relaxed);
    }
    !matched
  }

  #[inline]
  #[doc(hidden)]
  pub fn finish_called(&self) -> bool {
    self.finish_called.load(Ordering::Relaxed)
  }

  #[inline]
  #[doc(hidden)]
  pub fn set_pitch_executed(&self) {
    self.pitch_executed.store(true, Ordering::Relaxed)
  }

  #[inline]
  #[doc(hidden)]
  pub fn set_normal_executed(&self) {
    self.normal_executed.store(true, Ordering::Relaxed)
  }

  #[inline]
  #[doc(hidden)]
  pub fn set_filter_matched(&self) {
    if self.filter().is_some() {
      self.filter_matched.store(true, Ordering::Relaxed);
    }
  }

  #[inline]
  #[doc(hidden)]
  pub fn set_finish_called(&self) {
    self.finish_called.store(true, Ordering::Relaxed)
  }
}

impl<C: Send> Display for LoaderItem<C> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    Display::fmt(&self.loader.request(), f)
  }
}

#[derive(Debug)]
pub struct LoaderItemList<'a, Context: Send>(pub &'a [LoaderItem<Context>]);

impl<Context: Send> Deref for LoaderItemList<'_, Context> {
  type Target = [LoaderItem<Context>];

  fn deref(&self) -> &Self::Target {
    self.0
  }
}

impl<Context: Send> Default for LoaderItemList<'_, Context> {
  fn default() -> Self {
    Self(&[])
  }
}

pub trait DisplayWithSuffix: Display {
  fn display_with_suffix(&self, suffix: &str) -> String {
    let mut request = self.to_string();
    if !request.is_empty() {
      request.push('!');
    }
    request.push_str(suffix);
    request
  }
}

impl<Context: Send> DisplayWithSuffix for LoaderItemList<'_, Context> {}
impl<Context: Send> DisplayWithSuffix for LoaderItem<Context> {}
impl<Context: Send> Display for LoaderItemList<'_, Context> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    for (index, loader) in self.0.iter().enumerate() {
      if index != 0 {
        f.write_str("!")?;
      }
      Display::fmt(loader, f)?;
    }
    Ok(())
  }
}

#[cacheable_dyn]
#[async_trait]
pub trait Loader<Context = ()>: Send + Sync
where
  Context: Send,
{
  /// Returns the structured request for this loader.
  fn request(&self) -> LoaderRequest<'_>;

  async fn run(&self, loader_context: &mut LoaderContext<Context>) -> Result<()> {
    // If loader does not implement normal stage,
    // it should inherit the result from the previous loader.
    loader_context.current_loader().set_finish_called();
    Ok(())
  }

  async fn pitch(&self, _loader_context: &mut LoaderContext<Context>) -> Result<()> {
    // noop
    Ok(())
  }

  /// Returns the loader type based on the module's package.json type field or file extension.
  /// This affects how the loader context interprets the module (e.g., "commonjs", "module").
  fn r#type(&self) -> Option<&str> {
    None
  }

  /// Canonical package loader name used by loader caching when resolved from `node_modules`.
  fn cache_name(&self) -> Option<&str> {
    None
  }

  /// Version identity used by loader caching.
  fn cache_version(&self) -> Option<&str> {
    None
  }

  /// Build dependency paths that fingerprint this loader implementation for caching.
  fn build_dependencies(&self) -> &[InternedPath] {
    &[]
  }

  /// Hashes loader-specific inputs into the cache etag before the chain runs.
  fn etag(&self, _context: &Context, _hasher: &mut RspackHasher) {}

  /// Selects the runtime responsible for executing this loader.
  fn execution_kind(&self) -> LoaderExecutionKind {
    LoaderExecutionKind::Native
  }
}

impl<C: Send> From<Arc<dyn Loader<C>>> for LoaderItem<C> {
  fn from(loader: Arc<dyn Loader<C>>) -> Self {
    Self::new(loader, None)
  }
}

impl<C: Send> LoaderItem<C> {
  pub(crate) fn new(loader: Arc<dyn Loader<C>>, metadata: Option<Arc<LoaderMetadata>>) -> Self {
    let execution_kind = match loader.execution_kind() {
      LoaderExecutionKind::Native => LoaderExecutionKind::Native,
      LoaderExecutionKind::JavaScript { parallel } => LoaderExecutionKind::JavaScript {
        parallel: !cfg!(target_family = "wasm")
          && (parallel
            || metadata
              .as_deref()
              .is_some_and(|metadata| metadata.parallel)),
      },
    };
    Self {
      loader,
      data: serde_json::Value::Null,
      metadata,
      execution_kind,
      pitch_executed: AtomicBool::new(false),
      normal_executed: AtomicBool::new(false),
      filter_matched: AtomicBool::new(false),
      finish_called: AtomicBool::new(false),
    }
  }
}

#[derive(Debug)]
pub struct ResourceParsedData {
  pub path: Utf8PathBuf,
  pub query: Option<String>,
  pub fragment: Option<String>,
}

pub fn parse_resource(resource: &str) -> ResourceParsedData {
  let (path, query, fragment) = split_resource(resource);

  ResourceParsedData {
    path: strip_zero_width_space_for_fragment(path)
      .into_owned()
      .into(),
    query: query.map(|q| strip_zero_width_space_for_fragment(q).into_owned()),
    fragment: fragment.map(str::to_owned),
  }
}

#[cfg(test)]
pub(crate) mod test {
  use rspack_paths::Utf8PathBuf;

  use super::parse_resource;

  #[test]
  fn should_handle_posix_non_len_blank_unicode_correctly() {
    let parsed = parse_resource("/a/b/c.js?{\"c\": \"\u{200b}#foo\"}");
    assert_eq!(parsed.path, Utf8PathBuf::from("/a/b/c.js"));
    assert_eq!(parsed.query, Some("?{\"c\": \"#foo\"}".into()));
    assert_eq!(parsed.fragment, None);
  }

  #[test]
  fn should_handle_win_non_len_blank_unicode_correctly() {
    let parsed = parse_resource("\\a\\b\\c.js?{\"c\": \"\u{200b}#foo\"}");
    assert_eq!(parsed.path, Utf8PathBuf::from(r#"\a\b\c.js"#));
    assert_eq!(parsed.query, Some("?{\"c\": \"#foo\"}".into()));
    assert_eq!(parsed.fragment, None);
  }
}
