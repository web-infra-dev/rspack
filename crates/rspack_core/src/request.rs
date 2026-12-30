//! Unresolved requests shared by the module factory and the resulting module.

use std::{
  borrow::Cow,
  fmt,
  sync::{Arc, LazyLock, OnceLock},
};

use cow_utils::CowUtils;
use memchr::{memchr, memmem, memrchr};
use rspack_intern::Atom;
use rspack_loader_runner::{BUILTIN_LOADER_PREFIX, ResourceData, Scheme, get_scheme};
use rspack_paths::{InternedPath, Utf8Path};
use rspack_util::{
  identifier::{split_at_query_mark, split_request_resource, strip_zero_width_space_for_fragment},
  node_path::NodePath,
};

use crate::{Context, ModuleRuleEnforce, ModuleType};

/// The part before the query or fragment. The resolver decides whether a
/// leading slash refers to a configured root or the filesystem root.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestTarget {
  Empty,
  Path(InternedPath),
  Bare(Atom),
  Builtin(Atom),
}

impl RequestTarget {
  fn parse(input: &str) -> Self {
    match input.as_bytes() {
      [] => Self::Empty,
      [b'.'] | [b'.', b'.'] | [b'.', b'/' | b'\\', ..] | [b'.', b'.', b'/' | b'\\', ..] => {
        Self::Path(input.into())
      }
      _ if Utf8Path::new(input).has_root() => Self::Path(input.into()),
      _ => Self::Bare(input.into()),
    }
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::Empty => "",
      Self::Path(path) => path.as_str(),
      Self::Bare(name) | Self::Builtin(name) => name.as_str(),
    }
  }
}

#[derive(Debug, Clone)]
pub enum ResourceRequest {
  Simple(RequestTarget),
  WithSuffix(Arc<RequestTargetWithSuffix>),
  Uri(Arc<RequestUri>),
}

#[derive(Debug)]
pub struct RequestTargetWithSuffix {
  target: RequestTarget,
  query: Option<Atom>,
  fragment: Option<Atom>,
  cached_request: OnceLock<Box<str>>,
}

/// Scheme plugins interpret the entire URI, including any literal delimiters.
#[derive(Debug)]
pub struct RequestUri {
  scheme: Scheme,
  value: Box<str>,
}

impl ResourceRequest {
  pub(crate) fn parse(input: &str) -> Self {
    let scheme = get_scheme(input);
    if scheme.is_none() {
      Self::parse_specifier(input)
    } else {
      Self::uri(input, scheme)
    }
  }

  fn uri(input: &str, scheme: Scheme) -> Self {
    Self::Uri(Arc::new(RequestUri {
      scheme,
      value: input.into(),
    }))
  }

  fn parse_specifier(input: &str) -> Self {
    let (target, query, fragment) = split_request_resource(input);
    let target = RequestTarget::parse(target);
    if query.is_none() && fragment.is_none() {
      return Self::Simple(target);
    }
    Self::WithSuffix(Arc::new(RequestTargetWithSuffix {
      target,
      query: query.map(Into::into),
      fragment: fragment.map(Into::into),
      cached_request: OnceLock::new(),
    }))
  }

  pub fn target(&self) -> Option<&RequestTarget> {
    match self {
      Self::Simple(target) => Some(target),
      Self::WithSuffix(resource) => Some(&resource.target),
      Self::Uri(_) => None,
    }
  }

  pub fn query(&self) -> Option<&str> {
    match self {
      Self::WithSuffix(resource) => resource.query.as_deref(),
      _ => None,
    }
  }

  pub fn fragment(&self) -> Option<&str> {
    match self {
      Self::WithSuffix(resource) => resource.fragment.as_deref(),
      _ => None,
    }
  }

  pub fn scheme(&self) -> &Scheme {
    match self {
      Self::Uri(uri) => &uri.scheme,
      _ => &Scheme::None,
    }
  }

  // Borrow the pieces without populating a nested resource's string cache.
  fn segments(&self) -> [&str; 3] {
    match self {
      Self::Simple(target) => [target.as_str(), "", ""],
      Self::Uri(uri) => [&uri.value, "", ""],
      Self::WithSuffix(resource) => [
        resource.target.as_str(),
        resource.query.as_deref().unwrap_or_default(),
        resource.fragment.as_deref().unwrap_or_default(),
      ],
    }
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::Simple(target) => target.as_str(),
      Self::Uri(uri) => &uri.value,
      Self::WithSuffix(resource) => resource
        .cached_request
        .get_or_init(|| self.segments().concat().into_boxed_str()),
    }
  }
}

/// Loader queries include '?' or '??'. A '#' in loader options is literal.
#[derive(Debug)]
pub struct InlineLoader {
  pub target: RequestTarget,
  pub query: Option<Atom>,
}

impl InlineLoader {
  fn parse(input: &str) -> Self {
    let (name, query) = split_at_query_mark(input);
    let target = if name.starts_with(BUILTIN_LOADER_PREFIX) {
      RequestTarget::Builtin(name.into())
    } else {
      RequestTarget::parse(name)
    };
    Self {
      target,
      query: query.map(Into::into),
    }
  }

  pub fn ident(&self) -> Option<Cow<'_, str>> {
    loader_ident(self.query.as_deref())
  }

  fn segments(&self) -> [&str; 2] {
    [
      self.target.as_str(),
      self.query.as_deref().unwrap_or_default(),
    ]
  }

  pub(crate) fn matches(&self, request: &str) -> bool {
    let [target, query] = self.segments();
    request.strip_prefix(target) == Some(query)
  }
}

pub(crate) fn loader_ident(query: Option<&str>) -> Option<Cow<'_, str>> {
  let ident = strip_zero_width_space_for_fragment(query?.strip_prefix("??")?);
  (!ident.is_empty()).then_some(ident)
}

impl fmt::Display for InlineLoader {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let [target, query] = self.segments();
    f.write_str(target)?;
    f.write_str(query)
  }
}

/// Configured loaders enabled by an inline request's prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleLoaderMode {
  All,
  PreAndPost,
  PostOnly,
  None,
}

impl RuleLoaderMode {
  fn split_prefix(input: &str) -> (Self, &str) {
    if let Some(rest) = input.strip_prefix("-!") {
      (Self::PostOnly, rest)
    } else if let Some(rest) = input.strip_prefix("!!") {
      (Self::None, rest)
    } else if let Some(rest) = input.strip_prefix('!') {
      (Self::PreAndPost, rest)
    } else {
      (Self::All, input)
    }
  }

  fn prefix(self) -> &'static str {
    match self {
      Self::All => "",
      Self::PreAndPost => "!",
      Self::PostOnly => "-!",
      Self::None => "!!",
    }
  }

  pub(crate) fn includes(self, enforce: &ModuleRuleEnforce) -> bool {
    match enforce {
      ModuleRuleEnforce::Pre => matches!(self, Self::All | Self::PreAndPost),
      ModuleRuleEnforce::Normal => self == Self::All,
      ModuleRuleEnforce::Post => self != Self::None,
    }
  }
}

/// Virtual resource to the left of `!=!`.
#[derive(Debug)]
pub struct MatchResource {
  pub resource: ResourceRequest,
  // ModuleType alone loses the original marker and aliases such as `mjs`.
  type_suffix: Option<Atom>,
}

impl MatchResource {
  fn parse(input: &str) -> Self {
    let (resource, type_suffix) = match split_type_suffix(input) {
      Some((resource, suffix)) => (resource, Some(suffix.into())),
      None => (input, None),
    };
    Self {
      resource: ResourceRequest::parse_specifier(resource),
      type_suffix,
    }
  }

  pub(crate) fn type_suffix(&self) -> &str {
    self.type_suffix.as_deref().unwrap_or_default()
  }

  pub fn module_type(&self) -> Option<ModuleType> {
    let (_, ty) = self.type_suffix().split_once('[')?;
    Some(ModuleType::from(ty.strip_suffix(']')?))
  }

  pub(crate) fn to_resource_data(&self, context: &Context) -> ResourceData {
    let value = self.resource.as_str();
    if !value.starts_with("./") && !value.starts_with("../") {
      return ResourceData::parse_match_resource(value.to_owned());
    }

    // Webpack joins before stripping the type suffix, so a filename stem of
    // "." or ".." must survive directory normalization.
    let (path, name) = if self.type_suffix.is_some()
      && let Some(index) = value.rfind(std::path::is_separator)
    {
      value.split_at(index + 1)
    } else {
      (value, "")
    };
    let mut joined = context
      .as_path()
      .node_join(path)
      .node_normalize()
      .into_string();
    joined.push_str(name);
    ResourceData::parse_match_resource(joined)
  }
}

/// Clones share the parsed request and its cached spelling.
#[derive(Debug, Clone)]
pub enum Request {
  Resource(ResourceRequest),
  Inline(Arc<InlineRequest>),
}

#[derive(Debug)]
pub struct InlineRequest {
  match_resource: Option<MatchResource>,
  rule_loader_mode: RuleLoaderMode,
  loaders: Box<[InlineLoader]>,
  resource: ResourceRequest,
  cached_request: OnceLock<Box<str>>,
}

impl Request {
  pub fn parse(input: &str) -> Self {
    let scheme = get_scheme(input);
    if !scheme.is_none() {
      return Self::Resource(ResourceRequest::uri(input, scheme));
    }
    let Some(first) = memchr(b'!', input.as_bytes()) else {
      return Self::Resource(ResourceRequest::parse_specifier(input));
    };

    let (match_resource, rest, scheme) = match input[first..].strip_prefix("!=!") {
      Some(rest) if first != 0 => (
        Some(MatchResource::parse(&input[..first])),
        rest,
        get_scheme(rest),
      ),
      _ => (None, input, scheme),
    };

    let mut loaders = Vec::new();
    let mut preserve_spelling = false;
    let (rule_loader_mode, resource) = if !scheme.is_none() {
      (RuleLoaderMode::All, ResourceRequest::uri(rest, scheme))
    } else {
      let (mode, mut chain) = RuleLoaderMode::split_prefix(rest);
      // Preserve the factory's handling of prefix-only requests.
      if chain.is_empty() && !rest.is_empty() {
        chain = rest;
        preserve_spelling = true;
      }
      while let Some((loader, tail)) = chain.split_once('!') {
        loaders.push(InlineLoader::parse(loader));
        // Repeated separators collapse for resolution but are observable in JS.
        preserve_spelling |= tail.starts_with('!');
        chain = tail.trim_start_matches('!');
      }
      (mode, ResourceRequest::parse(chain))
    };

    Self::Inline(Arc::new(InlineRequest {
      match_resource,
      rule_loader_mode,
      loaders: loaders.into_boxed_slice(),
      resource,
      cached_request: if preserve_spelling {
        OnceLock::from(Box::from(input))
      } else {
        OnceLock::new()
      },
    }))
  }

  pub(crate) fn is_empty(&self) -> bool {
    matches!(
      self,
      Self::Resource(ResourceRequest::Simple(RequestTarget::Empty))
    )
  }

  pub fn resource(&self) -> &ResourceRequest {
    match self {
      Self::Resource(resource) => resource,
      Self::Inline(request) => &request.resource,
    }
  }

  pub fn match_resource(&self) -> Option<&MatchResource> {
    match self {
      Self::Resource(_) => None,
      Self::Inline(request) => request.match_resource.as_ref(),
    }
  }

  pub fn rule_loader_mode(&self) -> RuleLoaderMode {
    match self {
      Self::Resource(_) => RuleLoaderMode::All,
      Self::Inline(request) => request.rule_loader_mode,
    }
  }

  pub fn inline_loaders(&self) -> &[InlineLoader] {
    match self {
      Self::Resource(_) => &[],
      Self::Inline(request) => &request.loaders,
    }
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::Resource(resource) => resource.as_str(),
      Self::Inline(request) => request.cached_request.get_or_init(|| request.format()),
    }
  }

  pub(crate) fn without_match_resource(&self) -> &str {
    let input = self.as_str();
    if self.match_resource().is_some()
      && let Some((_, rest)) = input.split_once("!=!")
    {
      return rest;
    }
    input
  }
}

impl fmt::Display for Request {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

impl InlineRequest {
  fn format(&self) -> Box<str> {
    let matched = self.match_resource.iter().flat_map(|matched| {
      let [target, query, fragment] = matched.resource.segments();
      [target, query, fragment, matched.type_suffix(), "!=!"]
    });
    let loaders = self.loaders.iter().flat_map(|loader| {
      let [target, query] = loader.segments();
      [target, query, "!"]
    });
    let segments = matched
      .chain([self.rule_loader_mode.prefix()])
      .chain(loaders)
      .chain(self.resource.segments());
    let mut output = String::with_capacity(segments.clone().map(str::len).sum());
    output.extend(segments);
    output.into_boxed_str()
  }
}

/// Context requests preserve leading `!`s and collapse separators in pairs.
pub(crate) struct ContextRequest<'a> {
  pub prefix: &'a str,
  loaders: Cow<'a, str>,
  pub resource: ResourceRequest,
}

impl<'a> ContextRequest<'a> {
  pub fn parse(input: &'a str) -> Self {
    let (chain, resource) = input.split_at(input.rfind('!').map_or(0, |i| i + 1));
    let loaders = chain.trim_start_matches('!');
    Self {
      prefix: &chain[..chain.len() - loaders.len()],
      loaders: loaders.trim_end_matches('!').cow_replace("!!", "!"),
      resource: ResourceRequest::parse(resource),
    }
  }

  pub fn inline_loaders(&self) -> impl Iterator<Item = &str> {
    self.loaders.split_terminator('!')
  }
}

fn split_type_suffix(input: &str) -> Option<(&str, &str)> {
  static MARKERS: LazyLock<[memmem::Finder<'static>; 2]> = LazyLock::new(|| {
    [
      memmem::Finder::new(b".rspack["),
      memmem::Finder::new(b".webpack["),
    ]
  });

  let body = input.strip_suffix(']')?;
  let bytes = body.as_bytes();
  // A suffix can only start after the previous closing bracket.
  let suffix_start = memrchr(b']', bytes).map_or(0, |index| index + 1);
  for marker in MARKERS.iter() {
    if let Some(start) = marker.find(&bytes[suffix_start..]) {
      let start = suffix_start + start;
      if start + marker.needle().len() < body.len() {
        return Some(input.split_at(start));
      }
    }
  }
  None
}
