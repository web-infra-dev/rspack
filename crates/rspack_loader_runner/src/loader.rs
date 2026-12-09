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
pub enum JavaScriptExecutionKind {
  Main,
  Parallel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderExecutionKind {
  Native,
  JavaScript(JavaScriptExecutionKind),
}

impl LoaderExecutionKind {
  #[inline]
  pub fn is_native(self) -> bool {
    matches!(self, Self::Native)
  }

  #[inline]
  pub fn is_javascript(self) -> bool {
    matches!(self, Self::JavaScript(_))
  }

  #[inline]
  pub fn javascript_kind(self) -> Option<JavaScriptExecutionKind> {
    match self {
      Self::Native => None,
      Self::JavaScript(kind) => Some(kind),
    }
  }

  #[inline]
  pub fn is_main(self) -> bool {
    matches!(self, Self::JavaScript(JavaScriptExecutionKind::Main))
  }

  #[inline]
  pub fn is_parallel(self) -> bool {
    matches!(self, Self::JavaScript(JavaScriptExecutionKind::Parallel))
  }
}

#[derive(Debug)]
pub struct LoaderItem<Context: Send> {
  #[debug("{}", loader.request())]
  loader: Arc<dyn Loader<Context>>,
  /// Loader request
  request: String,
  /// An absolute path or a virtual path for represent the loader.
  /// The absolute path is used to represent a loader stayed on the JS side.
  /// `$` split chain may be used to represent a composed loader chain from the JS side.
  /// Virtual path with a builtin protocol to represent a loader from the native side. e.g "builtin:".
  #[allow(dead_code)]
  path: Utf8PathBuf,
  /// Query of a loader, starts with `?`
  #[allow(dead_code)]
  query: Option<String>,
  /// Fragment of a loader, starts with `#`.
  #[allow(dead_code)]
  fragment: Option<String>,
  /// Data shared between pitching and normal
  data: serde_json::Value,
  r#type: String,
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
  pub fn request(&self) -> &str {
    &self.request
  }

  #[inline]
  pub fn path(&self) -> &Utf8Path {
    &self.path
  }

  #[inline]
  pub fn query(&self) -> Option<&str> {
    self.query.as_deref()
  }

  #[inline]
  pub fn r#type(&self) -> &str {
    &self.r#type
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
    write!(f, "{}", self.request)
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
    let s = self.to_string();
    if s.is_empty() {
      return suffix.to_string();
    }
    self.to_string() + "!" + suffix
  }
}

impl<Context: Send> DisplayWithSuffix for LoaderItemList<'_, Context> {}
impl<Context: Send> DisplayWithSuffix for LoaderItem<Context> {}
impl<Context: Send> Display for LoaderItemList<'_, Context> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let s = self
      .0
      .iter()
      .map(|item| item.to_string())
      .collect::<Vec<_>>()
      .join("!");

    write!(f, "{s}")
  }
}

#[cacheable_dyn]
#[async_trait]
pub trait Loader<Context = ()>: Send + Sync
where
  Context: Send,
{
  /// Returns the request string for this loader
  fn request(&self) -> Cow<'_, str>;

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
    let request = loader.request().into_owned();
    let execution_kind = match loader.execution_kind() {
      LoaderExecutionKind::Native => LoaderExecutionKind::Native,
      LoaderExecutionKind::JavaScript(kind) => {
        if !cfg!(target_family = "wasm")
          && (kind == JavaScriptExecutionKind::Parallel
            || metadata
              .as_deref()
              .is_some_and(|metadata| metadata.parallel))
        {
          LoaderExecutionKind::JavaScript(JavaScriptExecutionKind::Parallel)
        } else {
          LoaderExecutionKind::JavaScript(JavaScriptExecutionKind::Main)
        }
      }
    };
    let ResourceParsedData {
      path,
      query,
      fragment,
    } = parse_resource(&request);
    let r#type = loader.r#type().map_or_default(str::to_owned);
    Self {
      loader,
      request,
      path,
      query,
      fragment,
      data: serde_json::Value::Null,
      r#type,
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
  use std::{borrow::Cow, sync::Arc};

  use rspack_cacheable::{cacheable, cacheable_dyn};
  use rspack_paths::Utf8PathBuf;

  use super::{Loader, LoaderItem};

  #[cacheable]
  #[allow(dead_code)]
  pub(crate) struct Custom;
  #[cacheable_dyn]
  #[async_trait::async_trait]
  impl Loader<()> for Custom {
    fn request(&self) -> Cow<'_, str> {
      "/rspack/custom-loader-1/index.js?foo=1#baz".into()
    }
  }

  #[cacheable]
  #[allow(dead_code)]
  pub(crate) struct Custom2;
  #[cacheable_dyn]
  #[async_trait::async_trait]
  impl Loader<()> for Custom2 {
    fn request(&self) -> Cow<'_, str> {
      "/rspack/custom-loader-2/index.js?bar=2#baz".into()
    }
  }

  #[cacheable]
  #[allow(dead_code)]
  pub(crate) struct Builtin;
  #[cacheable_dyn]
  #[async_trait::async_trait]
  impl Loader<()> for Builtin {
    fn request(&self) -> Cow<'_, str> {
      "builtin:test-loader".into()
    }
  }

  #[cacheable]
  pub(crate) struct PosixNonLenBlankUnicode;

  #[cacheable_dyn]
  #[async_trait::async_trait]
  impl Loader<()> for PosixNonLenBlankUnicode {
    fn request(&self) -> Cow<'_, str> {
      "/a/b/c.js?{\"c\": \"\u{200b}#foo\"}".into()
    }
  }

  #[cacheable]
  pub(crate) struct WinNonLenBlankUnicode;
  #[cacheable_dyn]
  #[async_trait::async_trait]
  impl Loader<()> for WinNonLenBlankUnicode {
    fn request(&self) -> Cow<'_, str> {
      "\\a\\b\\c.js?{\"c\": \"\u{200b}#foo\"}".into()
    }
  }

  #[test]
  fn should_handle_posix_non_len_blank_unicode_correctly() {
    let c1 = Arc::new(PosixNonLenBlankUnicode) as Arc<dyn Loader<()>>;
    let l: LoaderItem<()> = c1.into();
    assert_eq!(l.path, Utf8PathBuf::from("/a/b/c.js"));
    assert_eq!(l.query, Some("?{\"c\": \"#foo\"}".into()));
    assert_eq!(l.fragment, None);
  }

  #[test]
  fn should_handle_win_non_len_blank_unicode_correctly() {
    let c1 = Arc::new(WinNonLenBlankUnicode) as Arc<dyn Loader<()>>;
    let l: LoaderItem<()> = c1.into();
    assert_eq!(l.path, Utf8PathBuf::from(r#"\a\b\c.js"#));
    assert_eq!(l.query, Some("?{\"c\": \"#foo\"}".into()));
    assert_eq!(l.fragment, None);
  }
}
