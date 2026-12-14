use std::{
  any::Any,
  borrow::Cow,
  fmt::Debug,
  sync::{Arc, OnceLock},
};

use anymap::CloneAny;
use rspack_cacheable::{
  ContextGuard, cacheable, cacheable_dyn,
  rkyv::string::ArchivedString,
  utils::PortablePath,
  with::{As, AsInterned, AsInternedConverter, AsPreset, Custom, CustomConverter},
};
use rspack_error::{Error, Result, ToStringResultToRspackResultExt};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf};
use rspack_resolver::{PackageJson, PackageJsonData};
use rspack_util::identifier::{format_resolved_resource, matches_resolved_resource};
use rustc_hash::FxHashMap;

use crate::{Scheme, get_scheme, parse_resource};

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
  query: Option<Box<str>>,
  fragment: Option<Box<str>>,
  uri: Box<str>,
  path: Box<str>,
  mimetype: Box<str>,
  parameters: Box<str>,
  encoding: Box<str>,
  encoded_content: Box<str>,
}

impl DataUriResource {
  pub fn new(
    resource: &ResourceData,
    mimetype: String,
    parameters: String,
    encoding: String,
    encoded_content: String,
  ) -> Self {
    Self {
      query: resource.query().map(Into::into),
      fragment: resource.fragment().map(Into::into),
      uri: resource.resource().into(),
      path: resource.path().map_or("", Utf8Path::as_str).into(),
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
  query: Option<Box<str>>,
  fragment: Option<Box<str>>,
  url: Box<str>,
  path: Box<str>,
  mimetype: Option<Box<str>>,
}

impl HttpUriResource {
  pub fn new(
    url: String,
    path: String,
    query: Option<&str>,
    fragment: Option<&str>,
    mimetype: Option<String>,
  ) -> Self {
    Self {
      query: query.map(Into::into),
      fragment: fragment.map(Into::into),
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
  query: Option<Box<str>>,
  fragment: Option<Box<str>>,
  resource: Box<str>,
  path: Option<Box<str>>,
  mimetype: Option<Box<str>>,
}

impl RawResource {
  pub fn new(resource: String, path: Option<String>, mimetype: Option<String>) -> Self {
    Self {
      query: None,
      fragment: None,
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

/// A resolved file shared by the resolver, module factory and loader runner.
/// Keeping the path private ensures its cached spelling cannot become stale.
#[cacheable(with=Custom)]
#[derive(Debug, Clone)]
pub struct FileResource {
  path: InternedPath,
  suffix: FileSuffix,
}

#[derive(Debug, Clone)]
enum FileSuffix {
  // Resolver results expose empty strings, while manually created files
  // may omit these fields. Neither requires a formatted resource string.
  Empty { has_query: bool, has_fragment: bool },
  Formatted(Arc<FormattedResource>),
}

#[derive(Debug)]
struct FormattedResource {
  query: Option<Box<str>>,
  fragment: Option<Box<str>>,
  cached_resource: OnceLock<Box<str>>,
}

// A different checkout root can introduce or remove a literal '#'. Rebuild
// the suffix representation after restoring the path, just like a fresh resolve.
impl CustomConverter for FileResource {
  type Target = (PortablePath, Option<Box<str>>, Option<Box<str>>);

  fn serialize(&self, guard: &ContextGuard) -> rspack_cacheable::Result<Self::Target> {
    Ok((
      PortablePath::new(self.path.as_path(), guard.project_root()),
      self.query().map(Into::into),
      self.fragment().map(Into::into),
    ))
  }

  fn deserialize(
    (path, query, fragment): Self::Target,
    guard: &ContextGuard,
  ) -> rspack_cacheable::Result<Self> {
    let path = path.into_path_string(guard.project_root());
    Ok(Self::from_owned(path.into(), query, fragment))
  }
}

impl FileResource {
  pub fn new(path: impl Into<InternedPath>) -> Self {
    Self::with_suffix(path, None, None)
  }

  pub fn with_suffix(
    path: impl Into<InternedPath>,
    query: Option<&str>,
    fragment: Option<&str>,
  ) -> Self {
    Self::from_owned(path.into(), query.map(Into::into), fragment.map(Into::into))
  }

  fn from_owned(path: InternedPath, query: Option<Box<str>>, fragment: Option<Box<str>>) -> Self {
    debug_assert!(!path.as_str().is_empty());
    let suffix = if query.as_deref().unwrap_or_default().is_empty()
      && fragment.as_deref().unwrap_or_default().is_empty()
      && !path.as_str().contains('#')
    {
      FileSuffix::Empty {
        has_query: query.is_some(),
        has_fragment: fragment.is_some(),
      }
    } else {
      FileSuffix::Formatted(Arc::new(FormattedResource {
        query,
        fragment,
        cached_resource: OnceLock::new(),
      }))
    };
    Self { path, suffix }
  }

  pub fn path(&self) -> &InternedPath {
    &self.path
  }

  pub fn into_path(self) -> InternedPath {
    self.path
  }

  pub fn query(&self) -> Option<&str> {
    match &self.suffix {
      FileSuffix::Empty { has_query, .. } => has_query.then_some(""),
      FileSuffix::Formatted(suffix) => suffix.query.as_deref(),
    }
  }

  pub fn fragment(&self) -> Option<&str> {
    match &self.suffix {
      FileSuffix::Empty { has_fragment, .. } => has_fragment.then_some(""),
      FileSuffix::Formatted(suffix) => suffix.fragment.as_deref(),
    }
  }

  pub fn as_str(&self) -> &str {
    match &self.suffix {
      FileSuffix::Empty { .. } => self.path.as_str(),
      FileSuffix::Formatted(suffix) => suffix.cached_resource.get_or_init(|| {
        format_resolved_resource(
          self.path.as_str(),
          self.query().unwrap_or_default(),
          self.fragment().unwrap_or_default(),
        )
        .into_boxed_str()
      }),
    }
  }
}

impl PartialEq for FileResource {
  fn eq(&self, other: &Self) -> bool {
    self.path == other.path && self.query() == other.query() && self.fragment() == other.fragment()
  }
}
impl Eq for FileResource {}

#[cacheable]
#[derive(Debug, Clone)]
pub enum Resource {
  File(FileResource),
  DataUri(Arc<DataUriResource>),
  HttpUri(Arc<HttpUriResource>),
  /// Preserves the original spelling for unresolved URIs and explicit overrides.
  Raw(Arc<RawResource>),
}

impl Resource {
  pub fn as_str(&self) -> &str {
    match self {
      Self::File(file) => file.as_str(),
      Self::DataUri(data) => &data.uri,
      Self::HttpUri(http) => &http.url,
      Self::Raw(raw) => &raw.resource,
    }
  }

  fn set_suffix(&mut self, query: Option<String>, fragment: Option<String>) {
    let (current_query, current_fragment) = match self {
      Self::File(file) => {
        *file = FileResource::from_owned(
          file.path.clone(),
          query.map(String::into_boxed_str),
          fragment.map(String::into_boxed_str),
        );
        return;
      }
      Self::DataUri(data) => {
        let data = Arc::make_mut(data);
        (&mut data.query, &mut data.fragment)
      }
      Self::HttpUri(http) => {
        let http = Arc::make_mut(http);
        (&mut http.query, &mut http.fragment)
      }
      Self::Raw(raw) => {
        let raw = Arc::make_mut(raw);
        (&mut raw.query, &mut raw.fragment)
      }
    };
    *current_query = query.map(String::into_boxed_str);
    *current_fragment = fragment.map(String::into_boxed_str);
  }
}

impl From<FileResource> for Resource {
  fn from(file: FileResource) -> Self {
    Self::File(file)
  }
}

impl From<DataUriResource> for Resource {
  fn from(data: DataUriResource) -> Self {
    Self::DataUri(Arc::new(data))
  }
}

impl From<HttpUriResource> for Resource {
  fn from(http: HttpUriResource) -> Self {
    Self::HttpUri(Arc::new(http))
  }
}

impl From<RawResource> for Resource {
  fn from(raw: RawResource) -> Self {
    Self::Raw(Arc::new(raw))
  }
}

fn classify_file_or_raw(
  resource: String,
  path: Option<String>,
  query: Option<&str>,
  fragment: Option<&str>,
  mimetype: Option<String>,
) -> Resource {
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
    FileResource::with_suffix(path_str, query, fragment).into()
  } else {
    let mut raw = RawResource::new(resource, path, mimetype);
    raw.query = query.map(Into::into);
    raw.fragment = fragment.map(Into::into);
    raw.into()
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct ResourceData {
  resource: Resource,
  context: Option<Box<str>>,
  description_data: Option<DescriptionData>,
}

impl ResourceData {
  pub fn new(resource: impl Into<Resource>) -> Self {
    Self {
      resource: resource.into(),
      context: None,
      description_data: None,
    }
  }

  /// Keeps the resource raw until a scheme plugin resolves it.
  pub fn parse_raw(resource: String) -> Self {
    let parsed = parse_resource(&resource);
    let mut raw = RawResource::new(resource, Some(parsed.path.into_string()), None);
    raw.query = parsed.query.map(String::into_boxed_str);
    raw.fragment = parsed.fragment.map(String::into_boxed_str);
    Self::new(raw)
  }

  /// Parses a resource string into `Resource::File` if it represents a schemeless
  /// absolute filesystem path, or `Resource::Raw` otherwise.
  pub fn parse(resource: String) -> Self {
    let parsed = parse_resource(&resource);
    let kind = classify_file_or_raw(
      resource,
      Some(parsed.path.into_string()),
      parsed.query.as_deref(),
      parsed.fragment.as_deref(),
      None,
    );
    Self::new(kind)
  }

  pub fn kind(&self) -> &Resource {
    &self.resource
  }

  pub fn set_resource(&mut self, resource: impl Into<Resource>) {
    self.resource = resource.into();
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
    match &mut self.resource {
      Resource::DataUri(data) if scheme.is_data() => {
        let data = Arc::make_mut(data);
        data.uri = resource.into_boxed_str();
        if let Some(path) = path {
          data.path = path.into_boxed_str();
        }
      }
      Resource::HttpUri(http) if matches!(scheme, Scheme::Http | Scheme::Https) => {
        let http = Arc::make_mut(http);
        http.url = resource.into_boxed_str();
        if let Some(path) = path {
          http.path = path.into_boxed_str();
        }
      }
      _ => {
        let mimetype = self.mimetype().map(str::to_owned);
        let path = path.or_else(|| self.path().map(|p| p.as_str().to_owned()));
        self.resource = classify_file_or_raw(
          resource,
          path,
          query.as_deref(),
          fragment.as_deref(),
          mimetype,
        );
        return;
      }
    }

    self.resource.set_suffix(query, fragment);
  }

  pub fn context(&self) -> Option<&str> {
    self.context.as_deref()
  }

  pub fn set_context(&mut self, context: Option<String>) {
    self.context = context.map(String::into_boxed_str);
  }

  pub fn get_scheme(&self) -> Scheme {
    match &self.resource {
      Resource::File(_) => Scheme::None,
      Resource::DataUri(_) => Scheme::Data,
      Resource::HttpUri(http) => {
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
      Resource::Raw(raw) => get_scheme(&raw.resource),
    }
  }

  pub fn resource(&self) -> &str {
    self.resource.as_str()
  }

  pub fn path(&self) -> Option<&Utf8Path> {
    match &self.resource {
      Resource::File(file) => Some(file.path().as_path()),
      Resource::DataUri(data) => Some(Utf8Path::new(&data.path)),
      Resource::HttpUri(http) => Some(Utf8Path::new(&http.path)),
      Resource::Raw(raw) => raw.path.as_deref().map(Utf8Path::new),
    }
  }

  pub fn query(&self) -> Option<&str> {
    match &self.resource {
      Resource::File(file) => file.query(),
      Resource::DataUri(data) => data.query.as_deref(),
      Resource::HttpUri(http) => http.query.as_deref(),
      Resource::Raw(raw) => raw.query.as_deref(),
    }
  }

  pub fn set_query(&mut self, query: Option<String>) {
    self
      .resource
      .set_suffix(query, self.fragment().map(str::to_owned));
  }

  pub fn fragment(&self) -> Option<&str> {
    match &self.resource {
      Resource::File(file) => file.fragment(),
      Resource::DataUri(data) => data.fragment.as_deref(),
      Resource::HttpUri(http) => http.fragment.as_deref(),
      Resource::Raw(raw) => raw.fragment.as_deref(),
    }
  }

  pub fn set_fragment(&mut self, fragment: Option<String>) {
    self
      .resource
      .set_suffix(self.query().map(str::to_owned), fragment);
  }

  pub fn description(&self) -> Option<&DescriptionData> {
    self.description_data.as_ref()
  }

  pub fn set_description(&mut self, description: Option<DescriptionData>) {
    self.description_data = description;
  }

  pub fn mimetype(&self) -> Option<&str> {
    match &self.resource {
      Resource::DataUri(data) => Some(&data.mimetype),
      Resource::HttpUri(http) => http.mimetype.as_deref(),
      Resource::Raw(raw) => raw.mimetype.as_deref(),
      Resource::File(_) => None,
    }
  }

  pub fn parameters(&self) -> Option<&str> {
    match &self.resource {
      Resource::DataUri(data) => Some(&data.parameters),
      _ => None,
    }
  }

  pub fn encoding(&self) -> Option<&str> {
    match &self.resource {
      Resource::DataUri(data) => Some(&data.encoding),
      _ => None,
    }
  }

  pub fn encoded_content(&self) -> Option<&str> {
    match &self.resource {
      Resource::DataUri(data) => Some(&data.encoded_content),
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
  #[cacheable(with=As<PortablePath>)]
  path: Utf8PathBuf,

  /// Raw package.json
  #[cacheable(with=AsInterned<AsPreset>)]
  json: DescriptionJson,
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
      path,
      json: DescriptionJson::Owned(json),
    }
  }

  pub fn from_package_json(package: &PackageJson) -> Self {
    Self {
      path: package.directory().to_path_buf(),
      json: DescriptionJson::Package(Arc::clone(package.description_data())),
    }
  }

  pub fn path(&self) -> &Utf8Path {
    &self.path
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
    (self.path, json)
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
