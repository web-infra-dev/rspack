//! Syntax of unresolved requests. Only actual filesystem paths participate in
//! cache relocation. Resolver input, including escapes and empty loader slots,
//! must otherwise round-trip verbatim.
use std::{
  fmt,
  hash::{Hash, Hasher},
  ops::Deref,
  sync::{Arc, OnceLock},
};

use memchr::{memchr, memchr2, memchr3};
use rspack_cacheable::{
  cacheable,
  utils::PortablePath,
  with::{As, AsPreset, Skip},
};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_intern::Atom;
use rspack_loader_runner::{Scheme, get_scheme};
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf};
use rspack_util::identifier::split_at_query_mark;
use url::Url;

/// The path or package name as written in a dependency. A leading slash in
/// an ordinary specifier can be interpreted by resolve.roots or an alias.
#[cacheable]
#[derive(Debug, Clone)]
pub enum ModuleSpecifier {
  Empty,
  Relative(#[cacheable(with=AsPreset)] Atom),
  Bare(#[cacheable(with=AsPreset)] Atom),
  RootRelative(#[cacheable(with=AsPreset)] Atom),
  Absolute(#[cacheable(with=As<PortablePath>)] InternedPath),
}

impl ModuleSpecifier {
  fn parse(input: impl AsRef<str> + Into<Atom>, allow_absolute: bool) -> Self {
    match input.as_ref().as_bytes() {
      [] => Self::Empty,
      [b'.'] | [b'.', b'.'] | [b'.', b'/' | b'\\', ..] | [b'.', b'.', b'/' | b'\\', ..] => {
        Self::Relative(input.into())
      }
      [b'/', ..] if !allow_absolute => Self::RootRelative(input.into()),
      _ if Utf8Path::new(input.as_ref()).is_absolute() => Self::Absolute(input.as_ref().into()),
      _ => Self::Bare(input.into()),
    }
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::Empty => "",
      Self::Relative(s) | Self::Bare(s) | Self::RootRelative(s) => s.as_str(),
      Self::Absolute(path) => path.as_str(),
    }
  }
}

/// Only file URIs with a lossless conversion to native paths are relocated.
/// Other URI schemes belong to their scheme plugins.
#[cacheable]
#[derive(Debug)]
pub struct FileRequestUri {
  #[cacheable(with=As<PortablePath>)]
  path: InternedPath,
  directory: bool,
  suffix: Box<str>,
  #[cacheable(with=Skip)]
  cached_uri: OnceLock<Box<str>>,
}

#[cacheable]
#[derive(Debug)]
pub enum RequestUri {
  File(FileRequestUri),
  Other { scheme: Scheme, uri: Box<str> },
}

impl RequestUri {
  fn parse(input: &str, scheme: Scheme) -> Self {
    if scheme.is_file()
      && let Ok(url) = Url::parse(input)
      && let Ok(path) = url.to_file_path()
      && let Ok(path) = Utf8PathBuf::from_path_buf(path)
    {
      let end = memchr2(b'?', b'#', input.as_bytes()).unwrap_or(input.len());
      let directory = input[..end].ends_with('/');
      if Self::file_url(&path, directory).is_some_and(|u| u.as_str() == &input[..end]) {
        return Self::File(FileRequestUri {
          path: path.into(),
          directory,
          suffix: input[end..].into(),
          cached_uri: OnceLock::new(),
        });
      }
    }
    Self::Other {
      scheme,
      uri: input.into(),
    }
  }

  fn file_url(path: &Utf8Path, directory: bool) -> Option<Url> {
    if directory {
      Url::from_directory_path(path.as_std_path()).ok()
    } else {
      Url::from_file_path(path.as_std_path()).ok()
    }
  }

  fn as_str(&self) -> &str {
    match self {
      Self::Other { uri, .. } => uri,
      Self::File(FileRequestUri {
        path,
        directory,
        suffix,
        cached_uri,
      }) => cached_uri.get_or_init(|| {
        let mut url =
          String::from(Self::file_url(path, *directory).expect("absolute file URI path"));
        url.push_str(suffix);
        url.into_boxed_str()
      }),
    }
  }
}

/// Optional syntax is shared only for specifiers which need it.
#[cacheable]
#[derive(Debug)]
pub struct QualifiedResource {
  specifier: ModuleSpecifier,
  trailing_separator: Option<char>,
  query: Option<Box<str>>,
  fragment: Option<Box<str>>,
  #[cacheable(with=Skip)]
  cached_request: OnceLock<Box<str>>,
}

#[cacheable]
#[derive(Debug, Clone)]
pub enum ResourceRequest {
  Specifier(ModuleSpecifier),
  Qualified(Arc<QualifiedResource>),
  Uri(Arc<RequestUri>),
  /// A synthetic plugin identifier that must never be split at loader separators.
  Raw(#[cacheable(with=AsPreset)] Atom),
}

impl ResourceRequest {
  fn parse(input: &str, allow_absolute: bool) -> Self {
    let scheme = get_scheme(input);
    if !scheme.is_none() {
      return Self::Uri(Arc::new(RequestUri::parse(input, scheme)));
    }
    let (path, query, fragment) = split_specifier(input);
    let (path, trailing_separator) = match path.as_bytes().last() {
      Some(b'/' | b'\\')
        if path.len() > 1
          && Utf8Path::new(path).is_absolute()
          && Utf8Path::new(&path[..path.len() - 1]).is_absolute() =>
      {
        (&path[..path.len() - 1], path.chars().next_back())
      }
      _ => (path, None),
    };
    let specifier = ModuleSpecifier::parse(path, allow_absolute);
    if query.is_none() && fragment.is_none() && trailing_separator.is_none() {
      return Self::Specifier(specifier);
    }
    Self::Qualified(Arc::new(QualifiedResource {
      specifier,
      trailing_separator,
      query: query.map(Into::into),
      fragment: fragment.map(Into::into),
      cached_request: OnceLock::new(),
    }))
  }

  pub fn specifier(&self) -> Option<&ModuleSpecifier> {
    match self {
      Self::Specifier(specifier) => Some(specifier),
      Self::Qualified(resource) => Some(&resource.specifier),
      Self::Raw(_) | Self::Uri(_) => None,
    }
  }

  pub fn query(&self) -> Option<&str> {
    match self {
      Self::Qualified(resource) => resource.query.as_deref(),
      _ => None,
    }
  }

  pub fn fragment(&self) -> Option<&str> {
    match self {
      Self::Qualified(resource) => resource.fragment.as_deref(),
      _ => None,
    }
  }

  pub fn trailing_separator(&self) -> Option<char> {
    match self {
      Self::Qualified(resource) => resource.trailing_separator,
      _ => None,
    }
  }

  pub fn scheme(&self) -> Scheme {
    match self {
      Self::Uri(uri) => match uri.as_ref() {
        RequestUri::File(_) => Scheme::File,
        RequestUri::Other { scheme, .. } => scheme.clone(),
      },
      _ => Scheme::None,
    }
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::Specifier(specifier) => specifier.as_str(),
      Self::Uri(uri) => uri.as_str(),
      Self::Raw(raw) => raw.as_str(),
      Self::Qualified(resource) => resource.cached_request.get_or_init(|| {
        let mut out = resource.specifier.as_str().to_owned();
        if let Some(separator) = resource.trailing_separator {
          out.push(separator);
        }
        if let Some(query) = &resource.query {
          out.push_str(query);
        }
        if let Some(fragment) = &resource.fragment {
          out.push_str(fragment);
        }
        out.into_boxed_str()
      }),
    }
  }
}

// Keep resolver escapes intact, including a leading '#' in package imports.
fn split_specifier(input: &str) -> (&str, Option<&str>, Option<&str>) {
  let start = if input.starts_with(r"\\?\") {
    4
  } else {
    usize::from(input.starts_with('#'))
  };
  let mut offset = start;
  let mut query = None;
  let mut end = input.len();
  while let Some(index) = memchr2(b'?', b'#', &input.as_bytes()[offset..]) {
    let index = offset + index;
    if input.as_bytes()[index] == b'?' {
      query.get_or_insert(index);
    } else if !input[..index].ends_with(['\0', '\u{200b}']) {
      end = index;
      break;
    }
    offset = index + 1;
  }
  (
    &input[..query.unwrap_or(end)],
    query.map(|q| &input[q..end]),
    (end < input.len()).then_some(&input[end..]),
  )
}

/// Configured loaders retained by the prefix. Explicit loaders always run.
#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleLoaders {
  All,
  PreAndPost,
  PostOnly,
  None,
}

impl RuleLoaders {
  pub fn prefix(self) -> &'static str {
    match self {
      Self::All => "",
      Self::PreAndPost => "!",
      Self::PostOnly => "-!",
      Self::None => "!!",
    }
  }

  pub fn includes_pre(self) -> bool {
    matches!(self, Self::All | Self::PreAndPost)
  }

  pub fn includes_normal(self) -> bool {
    self == Self::All
  }

  pub fn includes_post(self) -> bool {
    self != Self::None
  }
}

/// Unlike a resource, an inline loader has no separate fragment.
#[cacheable]
#[derive(Debug)]
pub struct InlineLoader {
  pub specifier: ModuleSpecifier,
  pub query: Option<Box<str>>,
}

impl InlineLoader {
  pub(crate) fn parse(input: &str) -> Self {
    let (name, query) = split_at_query_mark(input);
    Self {
      specifier: ModuleSpecifier::parse(name, true),
      query: query.map(Into::into),
    }
  }

  pub fn is_empty(&self) -> bool {
    self.specifier.as_str().is_empty() && self.query.is_none()
  }

  fn write_to(&self, out: &mut String) {
    out.push_str(self.specifier.as_str());
    if let Some(query) = &self.query {
      out.push_str(query);
    }
  }

  pub fn to_request_string(&self) -> String {
    let mut out = String::new();
    self.write_to(&mut out);
    out
  }
}

#[cacheable]
#[derive(Debug)]
pub struct InlineRequest {
  match_resource: Option<ResourceRequest>,
  rule_loaders: RuleLoaders,
  inline_loaders: Arc<[InlineLoader]>,
  resource: ResourceRequest,
  #[cacheable(with=Skip)]
  cached_request: OnceLock<Box<str>>,
}

impl InlineRequest {
  fn as_str(&self) -> &str {
    self.cached_request.get_or_init(|| {
      let mut out = String::new();
      if let Some(resource) = &self.match_resource {
        out.push_str(resource.as_str());
        out.push_str("!=!");
      }
      out.push_str(self.rule_loaders.prefix());
      for loader in self.inline_loaders.iter() {
        loader.write_to(&mut out);
        out.push('!');
      }
      out.push_str(self.resource.as_str());
      out.into_boxed_str()
    })
  }
}

/// Shared by dependencies, the factory and the resulting module. Cloning a
/// request copies only interned handles or the reference to its parsed syntax.
#[cacheable]
#[derive(Debug, Clone)]
pub enum Request {
  Resource(ResourceRequest),
  Inline(Arc<InlineRequest>),
}

const _: () = assert!(std::mem::size_of::<Request>() <= 16);

impl Request {
  pub fn raw(value: &str) -> Self {
    Self::Resource(ResourceRequest::Raw(value.into()))
  }

  pub fn empty() -> Self {
    Self::Resource(ResourceRequest::Specifier(ModuleSpecifier::Empty))
  }

  pub fn parse(input: &str) -> Self {
    let Some(first) = memchr(b'!', input.as_bytes()) else {
      return Self::Resource(ResourceRequest::parse(input, false));
    };
    let scheme = get_scheme(input);
    if !scheme.is_none() {
      return Self::Resource(ResourceRequest::Uri(Arc::new(RequestUri::parse(
        input, scheme,
      ))));
    }
    let (match_resource, rest) = match input[first..].strip_prefix("!=!") {
      Some(rest) if first != 0 => (Some(&input[..first]), rest),
      _ => (None, input),
    };
    let (rule_loaders, loaders, resource) =
      if match_resource.is_none() || get_scheme(rest).is_none() {
        let rule_loaders = if rest.starts_with("-!") {
          RuleLoaders::PostOnly
        } else if rest.starts_with("!!") {
          RuleLoaders::None
        } else if rest.starts_with('!') {
          RuleLoaders::PreAndPost
        } else {
          RuleLoaders::All
        };
        let mut segments = rest[rule_loaders.prefix().len()..].split('!');
        let resource = segments.next_back().unwrap_or_default();
        (
          rule_loaders,
          segments.map(InlineLoader::parse).collect::<Arc<[_]>>(),
          resource,
        )
      } else {
        (RuleLoaders::All, Arc::default(), rest)
      };
    // Loader pitches can emit a chain of resolved filesystem paths. A rule
    // prefix alone (e.g. "!!/asset.svg") still allows resolve.roots.
    let has_file_loader = loaders
      .iter()
      .any(|loader| matches!(loader.specifier, ModuleSpecifier::Absolute(_)));
    Self::Inline(Arc::new(InlineRequest {
      match_resource: match_resource.map(|name| ResourceRequest::parse(name, has_file_loader)),
      rule_loaders,
      inline_loaders: loaders,
      resource: ResourceRequest::parse(resource, has_file_loader),
      cached_request: OnceLock::new(),
    }))
  }

  /// Context elements share the resolved loader prefix, even when a glob
  /// produces thousands of distinct resource names.
  pub(crate) fn loader_prefix(&self, loaders: Vec<InlineLoader>) -> Self {
    if self.match_resource().is_none()
      && self.rule_loaders() == RuleLoaders::All
      && loaders.is_empty()
    {
      return Self::empty();
    }
    Self::Inline(Arc::new(InlineRequest {
      match_resource: self.match_resource().cloned(),
      rule_loaders: self.rule_loaders(),
      inline_loaders: loaders.into(),
      resource: ResourceRequest::Specifier(ModuleSpecifier::Empty),
      cached_request: OnceLock::new(),
    }))
  }

  pub(crate) fn context_element(&self, resource: &str) -> Self {
    match self {
      Self::Resource(_) => Self::parse(resource),
      Self::Inline(prefix) => Self::Inline(Arc::new(InlineRequest {
        match_resource: prefix.match_resource.clone(),
        rule_loaders: prefix.rule_loaders,
        inline_loaders: Arc::clone(&prefix.inline_loaders),
        resource: ResourceRequest::parse(resource, true),
        cached_request: OnceLock::new(),
      })),
    }
  }

  pub fn is_empty(&self) -> bool {
    matches!(self, Self::Resource(resource) if resource.as_str().is_empty())
  }

  pub fn resource(&self) -> &ResourceRequest {
    match self {
      Self::Resource(resource) => resource,
      Self::Inline(request) => &request.resource,
    }
  }

  pub fn without_match_resource(&self) -> &str {
    match self.match_resource() {
      Some(resource) => &self.as_str()[resource.as_str().len() + "!=!".len()..],
      None => self.as_str(),
    }
  }

  pub fn match_resource(&self) -> Option<&ResourceRequest> {
    match self {
      Self::Resource(_) => None,
      Self::Inline(request) => request.match_resource.as_ref(),
    }
  }

  pub fn rule_loaders(&self) -> RuleLoaders {
    match self {
      Self::Resource(_) => RuleLoaders::All,
      Self::Inline(request) => request.rule_loaders,
    }
  }

  pub fn inline_loaders(&self) -> &[InlineLoader] {
    match self {
      Self::Resource(_) => &[],
      Self::Inline(request) => &request.inline_loaders,
    }
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::Resource(resource) => resource.as_str(),
      Self::Inline(request) => request.as_str(),
    }
  }
}

impl Default for Request {
  fn default() -> Self {
    Self::empty()
  }
}

impl PartialEq for Request {
  fn eq(&self, other: &Self) -> bool {
    self.as_str() == other.as_str()
  }
}

impl Eq for Request {}

impl Hash for Request {
  fn hash<H: Hasher>(&self, state: &mut H) {
    Hash::hash(self.as_str(), state);
  }
}

impl Deref for Request {
  type Target = str;

  #[inline]
  fn deref(&self) -> &Self::Target {
    self.as_str()
  }
}

impl AsRef<str> for Request {
  #[inline]
  fn as_ref(&self) -> &str {
    self.as_str()
  }
}

impl fmt::Display for Request {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

impl PartialEq<str> for Request {
  #[inline]
  fn eq(&self, other: &str) -> bool {
    self.as_str() == other
  }
}

impl PartialEq<&str> for Request {
  #[inline]
  fn eq(&self, other: &&str) -> bool {
    self.as_str() == *other
  }
}

impl From<&str> for Request {
  #[inline]
  fn from(value: &str) -> Self {
    Self::parse(value)
  }
}

impl From<String> for Request {
  #[inline]
  fn from(value: String) -> Self {
    Self::parse(&value)
  }
}

impl From<Atom> for Request {
  #[inline]
  fn from(value: Atom) -> Self {
    // Reuse the parser's interned string for the common case of an import
    // with no URI scheme, loader syntax or suffix.
    let input = value.as_str();
    if memchr3(b'!', b'?', b'#', input.as_bytes()).is_none()
      && !input.contains(':')
      && !input.ends_with(['/', '\\'])
    {
      return Self::Resource(ResourceRequest::Specifier(ModuleSpecifier::parse(
        value, false,
      )));
    }
    Self::parse(input)
  }
}

impl RspackHash for Request {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    RspackHash::hash(self.as_str(), state);
  }
}

/// Both strings borrow the same resolved loader chain. Only the user-facing
/// request includes matchResource, and it omits loaders supplied by rules.
pub enum ResolvedRequest<'a> {
  Module {
    loaders: &'a [crate::BoxLoader],
    resource: &'a crate::Resource,
  },
  User {
    match_resource: Option<&'a crate::Resource>,
    inline_loaders: &'a [crate::BoxLoader],
    resource: &'a crate::Resource,
  },
}

impl ResolvedRequest<'_> {
  pub fn to_request_string(&self) -> String {
    let (match_resource, loaders, resource) = match self {
      Self::Module { loaders, resource } => (None, loaders, resource),
      Self::User {
        match_resource,
        inline_loaders,
        resource,
      } => (*match_resource, inline_loaders, resource),
    };
    let mut out = String::with_capacity(resource.as_str().len());
    if let Some(match_resource) = match_resource {
      out.push_str(match_resource.as_str());
      out.push_str("!=!");
    }
    for loader in *loaders {
      loader.request().write_to(&mut out);
      out.push('!');
    }
    out.push_str(resource.as_str());
    out
  }
}
