use std::{any::Any, borrow::Cow, fmt::Debug, sync::Arc};

use anymap::CloneAny;
use once_cell::sync::OnceCell;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  rkyv::string::ArchivedString,
  with::{AsInterned, AsInternedConverter, AsPreset, Skip},
};
use rspack_error::{Error, Result, ToStringResultToRspackResultExt};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path, Utf8PathBuf};
use rspack_resolver::{PackageJson, PackageJsonData};
use rspack_util::identifier::format_resolved_resource;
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
struct PathResource {
  path: InternedPath,
  query: Option<String>,
  fragment: Option<String>,
  // An initialized None lets resource() borrow the path directly.
  #[cacheable(with=Skip)]
  resource: OnceCell<Option<String>>,
}

impl PathResource {
  fn new(path: InternedPath, query: Option<String>, fragment: Option<String>) -> Self {
    Self {
      path,
      query,
      fragment,
      resource: OnceCell::new(),
    }
  }

  fn path(&self) -> &Utf8Path {
    self.path.as_path().assert_utf8()
  }

  fn resource(&self) -> &str {
    let path = self.path().as_str();
    self
      .resource
      .get_or_init(|| {
        match derive_resource(path, self.query.as_deref(), self.fragment.as_deref()) {
          Cow::Borrowed(_) => None,
          Cow::Owned(resource) => Some(resource),
        }
      })
      .as_deref()
      .unwrap_or(path)
  }
}

#[cacheable]
#[derive(Debug, Clone, Default)]
struct RawResource {
  resource: String,
  path: Option<String>,
  query: Option<String>,
  fragment: Option<String>,
}

#[cacheable]
#[derive(Debug, Clone)]
enum ResourceInner {
  Path(PathResource),
  Raw(Box<RawResource>),
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct ResourceData {
  inner: ResourceInner,
  description: Option<DescriptionData>,
  context: Option<String>,
  mimetype: Option<String>,
  parameters: Option<String>,
  encoding: Option<String>,
  encoded_content: Option<String>,
}

impl Default for ResourceData {
  fn default() -> Self {
    Self {
      inner: ResourceInner::Raw(Box::default()),
      description: None,
      context: None,
      mimetype: None,
      parameters: None,
      encoding: None,
      encoded_content: None,
    }
  }
}

fn derive_resource<'a>(path: &'a str, query: Option<&str>, fragment: Option<&str>) -> Cow<'a, str> {
  let query = query.unwrap_or_default();
  let fragment = fragment.unwrap_or_default();
  if query.is_empty() && fragment.is_empty() && !path.contains('#') {
    Cow::Borrowed(path)
  } else {
    Cow::Owned(format_resolved_resource(path, query, fragment))
  }
}

impl ResourceInner {
  fn new(
    resource: Option<String>,
    path: Option<Utf8PathBuf>,
    query: Option<String>,
    fragment: Option<String>,
  ) -> Self {
    if let Some(p) = &path
      && p.is_absolute()
    {
      let is_path = match &resource {
        None => get_scheme(p.as_str()).is_none(),
        Some(res) => {
          get_scheme(res).is_none()
            && res == derive_resource(p.as_str(), query.as_deref(), fragment.as_deref()).as_ref()
        }
      };
      if is_path {
        return Self::Path(PathResource::new(p.as_path().into(), query, fragment));
      }
    }

    let resource = resource.unwrap_or_else(|| {
      path.as_deref().map_or_else(String::new, |p| {
        derive_resource(p.as_str(), query.as_deref(), fragment.as_deref()).into_owned()
      })
    });
    Self::Raw(Box::new(RawResource {
      resource,
      path: path.map(Utf8PathBuf::into_string),
      query,
      fragment,
    }))
  }
}

impl From<String> for ResourceData {
  fn from(resource: String) -> Self {
    if get_scheme(&resource).is_data() {
      return Self::new(Some(resource), None, None, None);
    }
    let parsed = parse_resource(&resource);
    Self::new(
      Some(resource),
      Some(parsed.path),
      parsed.query,
      parsed.fragment,
    )
  }
}

impl ResourceData {
  pub fn new(
    resource: Option<String>,
    path: Option<Utf8PathBuf>,
    query: Option<String>,
    fragment: Option<String>,
  ) -> Self {
    Self {
      inner: ResourceInner::new(resource, path, query, fragment),
      ..Default::default()
    }
  }

  pub fn set_resource(
    &mut self,
    resource: Option<String>,
    path: Option<Utf8PathBuf>,
    query: Option<String>,
    fragment: Option<String>,
  ) {
    self.inner = ResourceInner::new(resource, path, query, fragment);
  }

  pub fn set_resource_str(&mut self, resource: String) {
    self.inner = Self::from(resource).inner;
  }

  pub fn resource(&self) -> &str {
    match &self.inner {
      ResourceInner::Path(path) => path.resource(),
      ResourceInner::Raw(raw) => &raw.resource,
    }
  }

  pub fn path(&self) -> Option<&Utf8Path> {
    match &self.inner {
      ResourceInner::Path(path) => Some(path.path()),
      ResourceInner::Raw(raw) => raw.path.as_deref().map(Utf8Path::new),
    }
  }

  pub fn query(&self) -> Option<&str> {
    match &self.inner {
      ResourceInner::Path(path) => path.query.as_deref(),
      ResourceInner::Raw(raw) => raw.query.as_deref(),
    }
  }

  pub fn fragment(&self) -> Option<&str> {
    match &self.inner {
      ResourceInner::Path(path) => path.fragment.as_deref(),
      ResourceInner::Raw(raw) => raw.fragment.as_deref(),
    }
  }

  pub fn get_scheme(&self) -> Scheme {
    match &self.inner {
      ResourceInner::Path(_) => Scheme::None,
      ResourceInner::Raw(raw) => raw
        .path
        .as_deref()
        .map_or_else(|| get_scheme(&raw.resource), get_scheme),
    }
  }

  pub fn description(&self) -> Option<&DescriptionData> {
    self.description.as_ref()
  }

  pub fn set_description(&mut self, description: Option<DescriptionData>) {
    self.description = description;
  }

  pub fn context(&self) -> Option<&str> {
    self.context.as_deref()
  }

  pub fn set_context(&mut self, context: Option<String>) {
    self.context = context;
  }

  pub fn mimetype(&self) -> Option<&str> {
    self.mimetype.as_deref()
  }

  pub fn set_mimetype(&mut self, mimetype: Option<String>) {
    self.mimetype = mimetype;
  }

  pub fn parameters(&self) -> Option<&str> {
    self.parameters.as_deref()
  }

  pub fn set_parameters(&mut self, parameters: Option<String>) {
    self.parameters = parameters;
  }

  pub fn encoding(&self) -> Option<&str> {
    self.encoding.as_deref()
  }

  pub fn set_encoding(&mut self, encoding: Option<String>) {
    self.encoding = encoding;
  }

  pub fn encoded_content(&self) -> Option<&str> {
    self.encoded_content.as_deref()
  }

  pub fn set_encoded_content(&mut self, encoded_content: Option<String>) {
    self.encoded_content = encoded_content;
  }
}

/// Used for [Rule.descriptionData](https://rspack.rs/config/module.html#ruledescriptiondata) and
/// package.json.sideEffects in tree shaking.
#[cacheable]
#[derive(Debug, Clone)]
pub struct DescriptionData {
  /// Path to package.json
  path: InternedPath,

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
  pub fn new(path: impl Into<InternedPath>, json: Arc<serde_json::Value>) -> Self {
    Self {
      path: path.into(),
      json: DescriptionJson::Owned(json),
    }
  }

  pub fn from_package_json(package: &PackageJson) -> Self {
    Self {
      path: InternedPath::from(package.directory()),
      json: DescriptionJson::Package(Arc::clone(package.description_data())),
    }
  }

  pub fn path(&self) -> &Utf8Path {
    self.path.as_path().assert_utf8()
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

  pub fn into_parts(self) -> (InternedPath, Arc<serde_json::Value>) {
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
