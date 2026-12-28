use std::{any::Any, borrow::Cow, fmt::Debug, sync::Arc};

use anymap::CloneAny;
use once_cell::sync::OnceCell;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  rkyv::string::ArchivedString,
  utils::PortablePath,
  with::{As, AsInner, AsInnerConverter, AsInterned, AsInternedConverter, AsPreset, Skip},
};
use rspack_error::{Error, Result, ToStringResultToRspackResultExt};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf};
use rspack_resolver::{PackageJson, PackageJsonData};
use rspack_util::identifier::{
  format_resolved_resource, matches_resolved_resource, parse_match_resource,
};
use rustc_hash::FxHashMap;

use crate::{ResourceParsedData, Scheme, get_scheme, parse_resource};

#[derive(Clone, PartialEq, Eq)]
pub enum Content {
  String(String),
  Buffer(Vec<u8>),
}

impl RspackHash for Content {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      Self::String(content) => content.hash(state),
      Self::Buffer(content) => state.write(content),
    }
  }
}

impl Content {
  pub fn try_into_string(self) -> Result<String> {
    match self {
      Content::String(s) => Ok(s),
      Content::Buffer(b) => String::from_utf8(b).to_rspack_result(),
    }
  }

  #[allow(unsafe_code)]
  pub fn into_string_lossy(self) -> String {
    match self {
      Content::String(s) => s,
      Content::Buffer(b) => {
        if simdutf8::basic::from_utf8(&b).is_ok() {
          // SAFETY: simdutf8 validated the buffer as UTF-8 above.
          unsafe { String::from_utf8_unchecked(b) }
        } else {
          String::from_utf8_lossy_owned(b)
        }
      }
    }
  }

  pub fn into_bytes(self) -> Vec<u8> {
    match self {
      Content::String(s) => s.into_bytes(),
      Content::Buffer(b) => b,
    }
  }

  pub fn is_buffer(&self) -> bool {
    matches!(self, Content::Buffer(..))
  }
}

impl TryFrom<Content> for String {
  type Error = Error;

  fn try_from(content: Content) -> Result<Self> {
    content.try_into_string()
  }
}

impl From<Content> for Vec<u8> {
  fn from(content: Content) -> Self {
    content.into_bytes()
  }
}

impl From<String> for Content {
  fn from(s: String) -> Self {
    Self::String(s)
  }
}

impl From<Vec<u8>> for Content {
  fn from(buf: Vec<u8>) -> Self {
    Self::Buffer(buf)
  }
}

impl Debug for Content {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let mut content = f.debug_struct("Content");

    let s = match self {
      Self::String(s) => s.clone(),
      Self::Buffer(b) => String::from_utf8_lossy(b).to_string(),
    };

    let ty = match self {
      Self::String(_) => "String",
      Self::Buffer(_) => "Buffer",
    };

    // Safe string truncation to approximately 20 characters
    let truncated = if s.len() <= 20 {
      s.as_str()
    } else {
      // Find the last character boundary at or before position 20
      let mut end = 20;
      while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
      }
      &s[0..end]
    };

    content.field(ty, &truncated.to_owned()).finish()
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct DataUriResource {
  uri: Box<str>,
  path: Box<str>,
  mimetype: Box<str>,
  parameters: Box<str>,
  encoding: Box<str>,
  encoded_content: Box<str>,
}

impl DataUriResource {
  pub fn new(
    uri: String,
    path: String,
    mimetype: String,
    parameters: String,
    encoding: String,
    encoded_content: String,
  ) -> Self {
    Self {
      uri: uri.into_boxed_str(),
      path: path.into_boxed_str(),
      mimetype: mimetype.into_boxed_str(),
      parameters: parameters.into_boxed_str(),
      encoding: encoding.into_boxed_str(),
      encoded_content: encoded_content.into_boxed_str(),
    }
  }

  pub fn uri(&self) -> &str {
    &self.uri
  }

  pub fn path(&self) -> &str {
    &self.path
  }

  pub fn mimetype(&self) -> &str {
    &self.mimetype
  }

  pub fn parameters(&self) -> &str {
    &self.parameters
  }

  pub fn encoding(&self) -> &str {
    &self.encoding
  }

  pub fn encoded_content(&self) -> &str {
    &self.encoded_content
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct HttpUriResource {
  url: Box<str>,
  path: Box<str>,
  mimetype: Option<Box<str>>,
}

impl HttpUriResource {
  pub fn new(url: String, path: String, mimetype: Option<String>) -> Self {
    Self {
      url: url.into_boxed_str(),
      path: path.into_boxed_str(),
      mimetype: mimetype.map(String::into_boxed_str),
    }
  }

  pub fn url(&self) -> &str {
    &self.url
  }

  pub fn path(&self) -> &str {
    &self.path
  }

  pub fn mimetype(&self) -> Option<&str> {
    self.mimetype.as_deref()
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct RawResource {
  resource: Box<str>,
  path: Option<Box<str>>,
  mimetype: Option<Box<str>>,
}

impl RawResource {
  pub fn new(resource: String, path: Option<String>, mimetype: Option<String>) -> Self {
    Self {
      resource: resource.into_boxed_str(),
      path: path.map(String::into_boxed_str),
      mimetype: mimetype.map(String::into_boxed_str),
    }
  }

  pub fn resource(&self) -> &str {
    &self.resource
  }

  pub fn path(&self) -> Option<&str> {
    self.path.as_deref()
  }

  pub fn mimetype(&self) -> Option<&str> {
    self.mimetype.as_deref()
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct FileResource {
  #[cacheable(with=As<PortablePath>)]
  path: InternedPath,
  #[cacheable(with=Skip)]
  size_hint: Option<std::num::NonZeroU32>,
  #[cacheable(with=Skip)]
  cached_resource: OnceCell<Option<Box<str>>>,
}

impl FileResource {
  pub fn new(path: impl Into<InternedPath>) -> Self {
    let path = path.into();
    debug_assert!(!path.as_str().is_empty());
    Self {
      path,
      size_hint: None,
      cached_resource: OnceCell::new(),
    }
  }

  pub fn path(&self) -> &InternedPath {
    &self.path
  }

  pub fn with_size_hint(mut self, size_hint: Option<std::num::NonZeroU32>) -> Self {
    self.size_hint = size_hint;
    self
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub enum ResourceKind {
  /// Derives the resource string from the portable path after cache restoration.
  File(FileResource),
  DataUri(Box<DataUriResource>),
  HttpUri(Box<HttpUriResource>),
  /// Preserves the original spelling for unresolved URIs and explicit overrides.
  Raw(Box<RawResource>),
}

impl From<FileResource> for ResourceKind {
  fn from(file: FileResource) -> Self {
    Self::File(file)
  }
}

impl From<DataUriResource> for ResourceKind {
  fn from(data: DataUriResource) -> Self {
    Self::DataUri(Box::new(data))
  }
}

impl From<HttpUriResource> for ResourceKind {
  fn from(http: HttpUriResource) -> Self {
    Self::HttpUri(Box::new(http))
  }
}

impl From<RawResource> for ResourceKind {
  fn from(raw: RawResource) -> Self {
    Self::Raw(Box::new(raw))
  }
}

fn classify_file_or_raw(
  resource: String,
  path: Option<String>,
  query: Option<&str>,
  fragment: Option<&str>,
  mimetype: Option<String>,
) -> ResourceKind {
  if get_scheme(&resource).is_none()
    && let Some(path_str) = path.as_deref()
    && Utf8Path::new(path_str).is_absolute()
    && matches_resolved_resource(
      path_str,
      query.unwrap_or(""),
      fragment.unwrap_or(""),
      &resource,
    )
  {
    FileResource::new(path_str).into()
  } else {
    RawResource::new(resource, path, mimetype).into()
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct ResourceData {
  kind: ResourceKind,
  // HTTP resources omit the leading `?` and `#` from these two fields.
  query: Option<Box<str>>,
  fragment: Option<Box<str>>,
  context: Option<Box<str>>,
  description: Option<DescriptionData>,
}

impl ResourceData {
  pub fn new(kind: impl Into<ResourceKind>) -> Self {
    Self {
      kind: kind.into(),
      query: None,
      fragment: None,
      context: None,
      description: None,
    }
  }

  /// Keeps the resource raw until a scheme plugin resolves it.
  pub fn parse_raw(resource: String) -> Self {
    let parsed = parse_resource(&resource);
    let raw = RawResource::new(resource, Some(parsed.path.into_string()), None);
    Self {
      query: parsed.query.map(String::into_boxed_str),
      fragment: parsed.fragment.map(String::into_boxed_str),
      ..Self::new(raw)
    }
  }

  /// Parses a resource string into `ResourceKind::File` if it represents a schemeless
  /// absolute filesystem path, or `ResourceKind::Raw` otherwise.
  pub fn parse(resource: String) -> Self {
    let parsed = parse_resource(&resource);
    Self::from_parsed(resource, parsed)
  }

  /// Accept loader hash escapes in the virtual resource before `!=!`.
  pub fn parse_match_resource(resource: String) -> Self {
    let (path, query, fragment) = parse_match_resource(&resource);
    let parsed = ResourceParsedData {
      path: path.into_owned().into(),
      query: query.map(Cow::into_owned),
      fragment: fragment.map(str::to_owned),
    };
    Self::from_parsed(resource, parsed)
  }

  fn from_parsed(resource: String, parsed: ResourceParsedData) -> Self {
    let kind = classify_file_or_raw(
      resource,
      Some(parsed.path.into_string()),
      parsed.query.as_deref(),
      parsed.fragment.as_deref(),
      None,
    );
    Self {
      query: parsed.query.map(String::into_boxed_str),
      fragment: parsed.fragment.map(String::into_boxed_str),
      ..Self::new(kind)
    }
  }

  pub fn kind(&self) -> &ResourceKind {
    &self.kind
  }

  pub fn set_kind(&mut self, kind: impl Into<ResourceKind>) {
    self.kind = kind.into();
  }

  pub fn update(
    &mut self,
    resource: String,
    path: Option<String>,
    query: Option<String>,
    fragment: Option<String>,
  ) {
    if self.resource() == resource
      && path
        .as_deref()
        .is_none_or(|p| self.path().map(Utf8Path::as_str) == Some(p))
      && self.query() == query.as_deref()
      && self.fragment() == fragment.as_deref()
    {
      return;
    }

    let scheme = get_scheme(&resource);
    match &mut self.kind {
      ResourceKind::DataUri(data) if scheme.is_data() => {
        data.uri = resource.into_boxed_str();
        if let Some(path) = path {
          data.path = path.into_boxed_str();
        }
      }
      ResourceKind::HttpUri(http) if matches!(scheme, Scheme::Http | Scheme::Https) => {
        http.url = resource.into_boxed_str();
        if let Some(path) = path {
          http.path = path.into_boxed_str();
        }
      }
      _ => {
        let mimetype = self.mimetype().map(str::to_owned);
        let path = path.or_else(|| self.path().map(|p| p.as_str().to_owned()));
        self.kind = classify_file_or_raw(
          resource,
          path,
          query.as_deref(),
          fragment.as_deref(),
          mimetype,
        );
      }
    }

    self.set_query(query);
    self.set_fragment(fragment);
  }

  pub fn context(&self) -> Option<&str> {
    self.context.as_deref()
  }

  pub fn set_context(&mut self, context: Option<String>) {
    self.context = context.map(String::into_boxed_str);
  }

  pub fn get_scheme(&self) -> Scheme {
    match &self.kind {
      ResourceKind::File(_) => Scheme::None,
      ResourceKind::DataUri(_) => Scheme::Data,
      ResourceKind::HttpUri(http) => {
        if http
          .url
          .as_bytes()
          .get(..6)
          .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"https:"))
        {
          Scheme::Https
        } else {
          Scheme::Http
        }
      }
      ResourceKind::Raw(raw) => get_scheme(&raw.resource),
    }
  }

  pub fn resource(&self) -> &str {
    match &self.kind {
      ResourceKind::File(file) => {
        let path_str = file.path.as_str();
        let query = self.query().unwrap_or_default();
        let fragment = self.fragment().unwrap_or_default();
        file
          .cached_resource
          .get_or_init(|| {
            if query.is_empty() && fragment.is_empty() && !path_str.contains('#') {
              None
            } else {
              Some(format_resolved_resource(path_str, query, fragment).into_boxed_str())
            }
          })
          .as_deref()
          .unwrap_or(path_str)
      }
      ResourceKind::DataUri(data) => &data.uri,
      ResourceKind::HttpUri(http) => &http.url,
      ResourceKind::Raw(raw) => &raw.resource,
    }
  }

  pub fn file_size_hint(&self) -> Option<std::num::NonZeroU32> {
    match &self.kind {
      ResourceKind::File(file) => file.size_hint,
      _ => None,
    }
  }

  pub fn path(&self) -> Option<&Utf8Path> {
    match &self.kind {
      ResourceKind::File(file) => Some(file.path().as_path()),
      ResourceKind::DataUri(data) => Some(Utf8Path::new(&data.path)),
      ResourceKind::HttpUri(http) => Some(Utf8Path::new(&http.path)),
      ResourceKind::Raw(raw) => raw.path.as_deref().map(Utf8Path::new),
    }
  }

  pub fn query(&self) -> Option<&str> {
    self.query.as_deref()
  }

  pub fn set_query(&mut self, query: Option<String>) {
    self.query = query.map(String::into_boxed_str);
    if let ResourceKind::File(file) = &mut self.kind {
      file.cached_resource.take();
    }
  }

  pub fn fragment(&self) -> Option<&str> {
    self.fragment.as_deref()
  }

  pub fn set_fragment(&mut self, fragment: Option<String>) {
    self.fragment = fragment.map(String::into_boxed_str);
    if let ResourceKind::File(file) = &mut self.kind {
      file.cached_resource.take();
    }
  }

  pub fn description(&self) -> Option<&DescriptionData> {
    self.description.as_ref()
  }

  pub fn set_description(&mut self, description: Option<DescriptionData>) {
    self.description = description;
  }

  pub fn mimetype(&self) -> Option<&str> {
    match &self.kind {
      ResourceKind::DataUri(data) => Some(&data.mimetype),
      ResourceKind::HttpUri(http) => http.mimetype.as_deref(),
      ResourceKind::Raw(raw) => raw.mimetype.as_deref(),
      ResourceKind::File(_) => None,
    }
  }

  pub fn parameters(&self) -> Option<&str> {
    match &self.kind {
      ResourceKind::DataUri(data) => Some(&data.parameters),
      _ => None,
    }
  }

  pub fn encoding(&self) -> Option<&str> {
    match &self.kind {
      ResourceKind::DataUri(data) => Some(&data.encoding),
      _ => None,
    }
  }

  pub fn encoded_content(&self) -> Option<&str> {
    match &self.kind {
      ResourceKind::DataUri(data) => Some(&data.encoded_content),
      _ => None,
    }
  }
}

/// Used for [Rule.descriptionData](https://rspack.rs/config/module.html#ruledescriptiondata) and
/// package.json.sideEffects in tree shaking.
#[cacheable]
#[derive(Debug, Clone)]
pub struct DescriptionData {
  /// Path to package.json
  #[cacheable(with=AsInner<As<PortablePath>>)]
  path: DescriptionPath,

  /// Raw package.json
  #[cacheable(with=AsInterned<AsPreset>)]
  json: DescriptionJson,
}

// Cache reads and callers with an owned path need no extra shared allocation.
#[derive(Debug, Clone)]
enum DescriptionPath {
  Package(Arc<Utf8PathBuf>),
  Owned(Utf8PathBuf),
}

impl AsInnerConverter for DescriptionPath {
  type Inner = Utf8PathBuf;

  fn to_inner(&self) -> &Utf8PathBuf {
    match self {
      Self::Package(path) => path,
      Self::Owned(path) => path,
    }
  }

  fn from_inner(path: Utf8PathBuf) -> Self {
    Self::Owned(path)
  }
}

/// Compact metadata outlives the resolver without retaining its original input.
/// Cache serialization materializes that object; cache reads use the owned variant.
#[derive(Debug, Clone)]
enum DescriptionJson {
  Package(Arc<PackageJsonData>),
  Owned(Arc<serde_json::Value>),
}

impl AsInternedConverter for DescriptionJson {
  type Inner = serde_json::Value;

  fn to_inner(&self) -> &Self::Inner {
    match self {
      Self::Package(package) => package.json(),
      Self::Owned(json) => json,
    }
  }

  fn from_interned(json: Arc<Self::Inner>) -> Self {
    Self::Owned(json)
  }
}

impl DescriptionData {
  pub fn new(path: Utf8PathBuf, json: Arc<serde_json::Value>) -> Self {
    Self {
      path: DescriptionPath::Owned(path),
      json: DescriptionJson::Owned(json),
    }
  }

  pub fn from_package_json(package: &PackageJson) -> Self {
    Self {
      path: DescriptionPath::Package(Arc::clone(package.description_directory())),
      json: DescriptionJson::Package(Arc::clone(package.description_data())),
    }
  }

  pub fn path(&self) -> &Utf8Path {
    self.path.to_inner()
  }

  pub fn json(&self) -> &serde_json::Value {
    self.json.to_inner()
  }

  pub fn is_object(&self) -> bool {
    match &self.json {
      DescriptionJson::Package(package) => package.is_object(),
      DescriptionJson::Owned(json) => json.is_object(),
    }
  }

  pub fn keys(&self) -> Vec<&str> {
    match &self.json {
      DescriptionJson::Package(package) => package.keys(),
      DescriptionJson::Owned(json) => json
        .as_object()
        .into_iter()
        .flat_map(|object| object.keys().map(String::as_str))
        .collect(),
    }
  }

  /// Reads only the requested property, leaving unrelated fields unmaterialized.
  pub fn get<'a>(
    &self,
    path: impl IntoIterator<Item = &'a str>,
  ) -> Option<Cow<'_, serde_json::Value>> {
    match &self.json {
      DescriptionJson::Package(package) => package.get(path).map(Cow::Borrowed),
      DescriptionJson::Owned(json) => path
        .into_iter()
        .try_fold(json.as_ref(), |value, key| value.get(key))
        .map(Cow::Borrowed),
    }
  }

  pub fn into_parts(self) -> (Utf8PathBuf, Arc<serde_json::Value>) {
    let json = match self.json {
      DescriptionJson::Package(package) => Arc::clone(package.json()),
      DescriptionJson::Owned(json) => json,
    };
    let path = match self.path {
      DescriptionPath::Package(path) => Arc::unwrap_or_clone(path),
      DescriptionPath::Owned(path) => path,
    };
    (path, json)
  }
}

pub type AdditionalData = anymap::Map<dyn Any + Send + Sync>;

#[cacheable_dyn]
pub trait ParseMetaValue: CloneAny + Send + Sync {
  fn clone_parse_meta(&self) -> Box<dyn ParseMetaValue>;
  fn into_any(self: Box<Self>) -> Box<dyn Any + Send + Sync>;
}

impl Clone for Box<dyn ParseMetaValue> {
  fn clone(&self) -> Self {
    self.clone_parse_meta()
  }
}

impl Debug for dyn ParseMetaValue {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ParseMetaValue").finish_non_exhaustive()
  }
}

#[cacheable_dyn]
impl ParseMetaValue for String {
  fn clone_parse_meta(&self) -> Box<dyn ParseMetaValue> {
    Box::new(self.clone())
  }

  fn into_any(self: Box<Self>) -> Box<dyn Any + Send + Sync> {
    self
  }
}

pub type ParseMeta = FxHashMap<String, Box<dyn ParseMetaValue>>;
