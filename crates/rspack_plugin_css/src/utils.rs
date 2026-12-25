use std::{
  borrow::Cow,
  sync::{Arc, LazyLock},
};

use heck::{ToKebabCase, ToLowerCamelCase};
use once_cell::sync::OnceCell;
use rspack_core::{
  ChunkGraph, Compilation, CompiledStringTemplate, CompilerOptions, CssExportType,
  CssExportsConvention, CssInheritedRenderCondition, CssModuleGeneratorOptions,
  CssModuleRenderCondition, Dependency, FileReplacements, GeneratorOptions, ImportAttributes,
  LocalIdentName, Module, ModuleType, NormalModule, ParseContext, PathData, PlaceholderKind,
  ResourceData,
};
use rspack_error::{Diagnostic, Error, Severity};
use rspack_hash::{HashDigest, HashFunction, HashSalt, RspackHashDigest, RspackHasher};
use rspack_paths::Utf8Path as Path;
use rspack_util::{
  identifier::{make_paths_relative, split_at_query_mark},
  placeholder::PlaceholderFinder,
};
use smol_str::SmolStr;

use crate::{dependency::CssImportDependency, parser_and_generator::CssParserAndGenerator};

pub const AUTO_PUBLIC_PATH_PLACEHOLDER: &str = "__RSPACK_PLUGIN_CSS_AUTO_PUBLIC_PATH__";
pub const RUNTIME_PUBLIC_PATH_PLACEHOLDER: &str = "__RSPACK_PLUGIN_CSS_RUNTIME_PUBLIC_PATH__";
pub const CSS_MODULE_ID_PLACEHOLDER: &str = "__RSPACK_PLUGIN_CSS_MODULE_ID__";
pub(crate) static AUTO_PUBLIC_PATH_MATCHER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(AUTO_PUBLIC_PATH_PLACEHOLDER));
pub(crate) static RUNTIME_PUBLIC_PATH_MATCHER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(RUNTIME_PUBLIC_PATH_PLACEHOLDER));
static CSS_MODULE_ID_MATCHER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(CSS_MODULE_ID_PLACEHOLDER));

fn prefix_leading_digit_or_dashes(s: &str) -> Cow<'_, str> {
  let bytes = s.as_bytes();
  if bytes.first().is_some_and(u8::is_ascii_digit)
    || (bytes.first() == Some(&b'-')
      && bytes
        .get(1)
        .is_some_and(|&b| b.is_ascii_digit() || b == b'-'))
  {
    Cow::Owned(format!("_{s}"))
  } else {
    Cow::Borrowed(s)
  }
}

pub(crate) fn css_generator_options(
  generator_options: Option<&GeneratorOptions>,
) -> &CssModuleGeneratorOptions {
  generator_options
    .and_then(GeneratorOptions::get_css_module)
    .expect("should have CssModuleGeneratorOptions")
}

pub(crate) fn source_order_to_i32(source_order: u32) -> i32 {
  source_order.try_into().unwrap_or(i32::MAX)
}

pub(crate) fn css_module_export_type(module: &dyn Module) -> Option<CssExportType> {
  let build_info = module.build_info();
  if let Some(parser_and_generator) = module.downcast_ref::<NormalModule>().and_then(|module| {
    module
      .parser_and_generator()
      .downcast_ref::<CssParserAndGenerator>()
  }) {
    parser_and_generator.effective_export_type(build_info)
  } else {
    build_info.css.as_deref().and_then(|css| css.export_type)
  }
}

pub(crate) fn css_render_conditions_from_module(
  module: &dyn Module,
) -> Vec<CssModuleRenderCondition> {
  module
    .build_info()
    .css
    .as_deref()
    .map_or_default(|css| css.render_conditions().cloned().collect())
}

pub(crate) fn css_module_has_charset(module: &dyn Module) -> bool {
  module
    .build_info()
    .css
    .as_deref()
    .is_some_and(|css| css.has_charset)
}

pub(crate) fn css_module_is_import_dependency(module: &dyn Module) -> bool {
  module
    .build_info()
    .css
    .as_deref()
    .is_some_and(|css| css.css_import_dependency)
}

pub(crate) fn css_module_resource(module: &dyn Module) -> Option<&str> {
  module
    .downcast_ref::<NormalModule>()
    .map(|module| module.resource_resolved_data().resource())
}

pub(crate) fn strip_css_identifier_modifiers(id: &str) -> &str {
  if id.ends_with(')') {
    if let Some((base, _)) = id.rsplit_once("(css-render-conditions|") {
      return base;
    }
    if let Some((base, _)) = id.rsplit_once("(css-export-type|") {
      return base;
    }
  }
  id
}

pub(crate) fn css_module_base_request<'a>(
  module_identifier: &'a str,
  module_type: &ModuleType,
  module_layer: Option<&str>,
) -> &'a str {
  let id = strip_css_identifier_modifiers(module_identifier);
  let request = id
    .strip_prefix(module_type.as_str())
    .and_then(|rest| rest.strip_prefix('|'))
    .unwrap_or(id);
  if let Some(layer) = module_layer {
    request
      .strip_suffix(']')
      .and_then(|rest| rest.strip_suffix(layer))
      .and_then(|rest| rest.strip_suffix('['))
      .unwrap_or(request)
  } else {
    request
  }
}

pub(crate) fn css_module_base_identifier(module: &dyn Module) -> SmolStr {
  SmolStr::from(strip_css_identifier_modifiers(module.identifier().as_str()))
}

/// Resolves the effective inherited and own render conditions for a CSS `@import`
/// target, folding conditional `@import` cycles back to the ancestor copy that
/// introduced the repeated stylesheet in this condition chain.
pub(crate) fn resolve_css_import_cycle_conditions(
  import: &CssImportDependency,
  target_base_request: &str,
) -> (Vec<CssInheritedRenderCondition>, CssModuleRenderCondition) {
  let inherited = import.inherited_render_conditions();
  if import.importer_base() == target_base_request {
    if let Some((last, rest)) = inherited.split_last()
      && last.from.as_str() == import.importer_base()
    {
      return (rest.to_vec(), last.condition.clone());
    }
    return (inherited.to_vec(), CssModuleRenderCondition::default());
  }
  if let Some(idx) = inherited
    .iter()
    .rposition(|entry| entry.from.as_str() == target_base_request)
  {
    return (inherited[..idx].to_vec(), inherited[idx].condition.clone());
  }
  (inherited.to_vec(), import.render_condition().clone())
}
pub(crate) fn css_attribute_export_type(
  attributes: Option<&ImportAttributes>,
) -> Option<CssExportType> {
  attributes
    .and_then(|attributes| attributes.get("type"))
    .and_then(|value| (value == "css").then_some(CssExportType::CssStyleSheet))
}

pub(crate) fn css_dependency_meta(
  dependency: &dyn Dependency,
) -> (Option<&CssImportDependency>, Option<CssExportType>) {
  let import = dependency.downcast_ref::<CssImportDependency>();
  let export_type = import
    .and_then(|dep| dep.export_type())
    .or_else(|| css_attribute_export_type(dependency.get_attributes()));
  (import, export_type)
}

/// Pre-rendered template pieces when `[local]` is the only per-identifier input.
/// Clones owned template fragments only when the enclosing `LocalIdentRenderCache` /
/// `LocalIdentOptions` is cloned.
#[derive(Debug, Clone)]
enum LocalIdentFastTemplate {
  Static(String),
  SingleLocal { prefix: String, suffix: String },
  MultiLocal(Vec<String>),
}

impl LocalIdentFastTemplate {
  fn render(&self, local: &str) -> String {
    match self {
      Self::Static(text) => text.clone(),
      Self::SingleLocal { prefix, suffix } => {
        let mut out = String::with_capacity(prefix.len() + local.len() + suffix.len());
        out.push_str(prefix);
        out.push_str(local);
        out.push_str(suffix);
        out
      }
      Self::MultiLocal(parts) => {
        let total = parts.iter().map(String::len).sum::<usize>()
          + local.len().saturating_mul(parts.len().saturating_sub(1));
        let mut out = String::with_capacity(total);
        for (idx, part) in parts.iter().enumerate() {
          if idx > 0 {
            out.push_str(local);
          }
          out.push_str(part);
        }
        out
      }
    }
  }
}

/// Values that only depend on the module and the generator options, reused by every local ident
/// rendered for the module.
#[derive(Debug, Clone)]
struct LocalIdentRenderCache {
  compiled_template: Arc<CompiledStringTemplate<'static>>,
  /// Replacement values for the filename placeholders of the local ident template.
  file_replacements: FileReplacements,
  /// Context-relative source resource path for `[hash]` / `[fullhash]` when it differs from `relative_resource`.
  relative_resource_for_hash: Option<String>,
  /// `[contenthash]` of the module source, empty unless the template uses it.
  content_hash: String,
  /// Prepared module ID (or placeholder) shared by all local ident template renders.
  module_id: Cow<'static, str>,
  needs_deferred_module_id: bool,
  chunk_name: String,
  folder: String,
  /// Pre-rendered template pieces when the template does not depend on a per-local hash.
  fast_template: Option<LocalIdentFastTemplate>,
}

impl LocalIdentRenderCache {
  fn has_local_placeholder(&self) -> bool {
    self
      .compiled_template
      .has_placeholder(PlaceholderKind::Local)
  }

  fn has_hash_placeholder(&self) -> bool {
    self
      .compiled_template
      .has_placeholder(PlaceholderKind::Hash)
  }

  fn has_full_hash_placeholder(&self) -> bool {
    self
      .compiled_template
      .has_placeholder(PlaceholderKind::FullHash)
  }

  fn has_id_placeholder(&self) -> bool {
    self.needs_deferred_module_id
  }

  fn new(options: &LocalIdentOptions<'_>) -> Self {
    let output = &options.compiler_options.output;
    let compiled_template = options
      .local_ident_name
      .template
      .compiled_template()
      .expect("CSS local ident name should be a string template");
    let has_hash = compiled_template.has_placeholder(PlaceholderKind::Hash)
      || compiled_template.has_placeholder(PlaceholderKind::FullHash);
    let has_id = compiled_template.has_placeholder(PlaceholderKind::Id);
    let is_named_module_ids = options.compiler_options.optimization.module_ids.is_named();
    let relative_source_resource = options
      .source_resource
      .filter(|_| has_hash || (has_id && is_named_module_ids))
      .map(|source_resource| {
        make_paths_relative(&options.compiler_options.context, source_resource)
      });
    let (module_id, needs_deferred_module_id) = if has_id && is_named_module_ids {
      let source_resource = relative_source_resource
        .as_deref()
        .unwrap_or(&options.relative_resource);
      (
        Cow::Owned(prepare_css_module_id(source_resource).into_owned()),
        false,
      )
    } else {
      (PathData::prepare_id(CSS_MODULE_ID_PLACEHOLDER), has_id)
    };
    let relative_resource_for_hash = relative_source_resource.filter(|_| has_hash);
    let content_hash = if compiled_template.has_placeholder(PlaceholderKind::ContentHash) {
      let mut hasher = RspackHasher::new(&output.hash_function);
      hasher.write(options.source.as_bytes());
      hasher
        .digest(&output.hash_digest)
        .non_numeric_only(output.hash_digest_length)
        .rendered(output.hash_digest_length)
        .to_string()
    } else {
      String::new()
    };

    let resource_path = split_at_query_mark(&options.relative_resource).0;
    let resource_path = resource_path.split('#').next().unwrap_or(resource_path);
    let chunk_name = Path::new(resource_path)
      .file_stem()
      .unwrap_or_default()
      .to_string();
    let folder = Path::new(&options.relative_resource)
      .parent()
      .and_then(|p| p.file_name())
      .unwrap_or("")
      .to_string();
    let file_replacements = FileReplacements::new(
      PathData::default()
        .filename(&options.relative_resource)
        .content_hash(&content_hash),
    );

    let has_local = compiled_template.has_placeholder(PlaceholderKind::Local);
    let has_hash_placeholder = compiled_template.has_placeholder(PlaceholderKind::Hash);
    let has_full_hash = compiled_template.has_placeholder(PlaceholderKind::FullHash);
    let needs_per_local_hash = has_full_hash || (has_hash_placeholder && !has_local);
    let fast_template = if !needs_per_local_hash
      && !options.local_ident_name.template.as_str().contains('\0')
      && !output.unique_name.contains('\0')
      && !options.relative_resource.contains('\0')
      && !content_hash.contains('\0')
    {
      let hash = if has_hash_placeholder && has_local {
        let hash_relative_resource = relative_resource_for_hash
          .as_deref()
          .unwrap_or(&options.relative_resource);
        options
          .hash_without_local
          .get_or_init(|| options.hash_ident(hash_relative_resource, None))
          .rendered(options.local_ident_hash_digest_length)
      } else {
        ""
      };
      if hash.contains('\0') {
        None
      } else {
        let rendered = LocalIdentNameRenderOptions {
          compiled_template: &compiled_template,
          path_data: PathData::default()
            .filename(&options.relative_resource)
            .chunk_name(&chunk_name)
            .hash(hash)
            .content_hash(&content_hash)
            .id(module_id.as_ref()),
          file_replacements: &file_replacements,
          local: "\0",
          local_ident_hash: "",
          unique_name: &output.unique_name,
          folder: &folder,
        }
        .render_local_ident_name();
        let mut parts = rendered.split('\0');
        let first = parts.next().unwrap_or_default().to_owned();
        match parts.next() {
          None => Some(LocalIdentFastTemplate::Static(first)),
          Some(second) => {
            let second = second.to_owned();
            match parts.next() {
              None => Some(LocalIdentFastTemplate::SingleLocal {
                prefix: first,
                suffix: second,
              }),
              Some(third) => {
                let mut all = vec![first, second, third.to_owned()];
                all.extend(parts.map(str::to_owned));
                Some(LocalIdentFastTemplate::MultiLocal(all))
              }
            }
          }
        }
      }
    } else {
      None
    };

    Self {
      compiled_template,
      file_replacements,
      relative_resource_for_hash,
      content_hash,
      module_id,
      needs_deferred_module_id,
      chunk_name,
      folder,
      fast_template,
    }
  }
}

fn local_ident_source_resource<'a>(
  resource_data: &'a ResourceData,
  match_resource: Option<&'a ResourceData>,
) -> &'a str {
  if let Some(match_resource) = match_resource {
    // Align with css-loader / webpack: keep `matchResource` verbatim so inline
    // `!=!` virtual modules (e.g. vue-loader / astroturf) do not collide.
    return match_resource.resource();
  }
  if resource_data.get_scheme().is_none()
    && let Some(path) = resource_data.path()
    && !path.as_str().is_empty()
  {
    // Use `resourcePath` without query/fragment so delivery-only queries
    // (e.g. `?inline`) and multi-export-type imports share class names.
    return path.as_str();
  }
  // Keep scheme URIs (e.g. `data:`) and query-only virtual modules verbatim.
  resource_data.resource()
}

#[derive(Debug, Clone)]
pub struct LocalIdentOptions<'a> {
  relative_resource: String,
  source_resource: Option<&'a str>,
  source: Arc<str>,
  /// With `[local]` in the template, `[hash]` shares one digest across local names.
  hash_without_local: OnceCell<RspackHashDigest>,
  /// Pre-seeded hasher containing salt, `unique_name`, and `relative_resource_for_hash`.
  base_hasher: OnceCell<RspackHasher>,
  /// Values reused by every local ident rendered for this module.
  render_cache: OnceCell<LocalIdentRenderCache>,
  compiler_options: &'a CompilerOptions,
  local_ident_name: &'a LocalIdentName,
  local_ident_hash_digest: HashDigest,
  local_ident_hash_digest_length: usize,
  local_ident_hash_function: HashFunction,
  local_ident_hash_salt: &'a HashSalt,
}

impl<'a> LocalIdentOptions<'a> {
  pub fn new(parse_context: &ParseContext<'a>, source: Arc<str>) -> Self {
    let resource_data = parse_context.resource_data;
    let match_resource = parse_context.module_match_resource;
    let compiler_options = parse_context.compiler_options;
    let generator_options = css_generator_options(parse_context.module_generator_options);
    let effective_resource = parse_context.effective_resource_data();
    // The shared identifier utility also normalizes Windows path separators.
    let relative_resource =
      make_paths_relative(&compiler_options.context, effective_resource.resource());
    let source_resource = local_ident_source_resource(resource_data, match_resource);
    let source_resource =
      (source_resource != effective_resource.resource()).then_some(source_resource);

    let local_ident_name = generator_options
      .local_ident_name
      .as_ref()
      .expect("should have local_ident_name when calculating css local ident module hash");
    let local_ident_hash_digest = generator_options
      .local_ident_hash_digest
      .expect("should have local_ident_hash_digest when calculating css local ident module hash");
    let local_ident_hash_digest_length = generator_options
      .local_ident_hash_digest_length
      .map(|len| len as usize)
      .expect(
        "should have local_ident_hash_digest_length when calculating css local ident module hash",
      );
    let local_ident_hash_function = generator_options
      .local_ident_hash_function
      .expect("should have local_ident_hash_function when calculating css local ident module hash");
    let local_ident_hash_salt = &generator_options.local_ident_hash_salt;

    Self {
      relative_resource,
      source_resource,
      source,
      hash_without_local: OnceCell::new(),
      base_hasher: OnceCell::new(),
      render_cache: OnceCell::new(),
      compiler_options,
      local_ident_name,
      local_ident_hash_digest,
      local_ident_hash_digest_length,
      local_ident_hash_function,
      local_ident_hash_salt,
    }
  }

  fn hash_ident(&self, relative_resource: &str, local: Option<&str>) -> RspackHashDigest {
    let base = self.base_hasher.get_or_init(|| {
      let output = &self.compiler_options.output;
      let mut hasher =
        RspackHasher::with_salt(&self.local_ident_hash_function, self.local_ident_hash_salt);
      if !output.unique_name.is_empty() {
        hasher.write(output.unique_name.as_bytes());
      }
      hasher.write(relative_resource.as_bytes());
      // Flush the shared prefix into the streaming state once so per-local
      // clones reuse it instead of re-hashing the buffered prefix.
      hasher.flush();
      hasher
    });
    let mut hasher = base.clone();
    if let Some(local) = local {
      hasher.write(local.as_bytes());
    }
    hasher.digest(&self.local_ident_hash_digest)
  }

  pub fn get_local_ident(&self, local: &str) -> String {
    let cache = self
      .render_cache
      .get_or_init(|| LocalIdentRenderCache::new(self));
    if let Some(fast_template) = &cache.fast_template {
      let local_ident = fast_template.render(local);
      return match prefix_leading_digit_or_dashes(&local_ident) {
        Cow::Borrowed(_) => local_ident,
        Cow::Owned(prefixed) => prefixed,
      };
    }

    let output = &self.compiler_options.output;
    let has_local = cache.has_local_placeholder();
    let has_hash = cache.has_hash_placeholder();
    let has_full_hash = cache.has_full_hash_placeholder();
    let hash_relative_resource = cache
      .relative_resource_for_hash
      .as_deref()
      .unwrap_or(&self.relative_resource);
    // `[fullhash]` always includes the local name, even with `[local]` in the template.
    let local_hash = (has_full_hash || (has_hash && !has_local))
      .then(|| self.hash_ident(hash_relative_resource, Some(local)));
    let local_ident_hash = local_hash.as_ref().map_or("", |hash| {
      hash.rendered(self.local_ident_hash_digest_length)
    });
    let hash = if has_hash && has_local {
      self
        .hash_without_local
        .get_or_init(|| self.hash_ident(hash_relative_resource, None))
        .rendered(self.local_ident_hash_digest_length)
    } else {
      local_ident_hash
    };
    let local_ident = LocalIdentNameRenderOptions {
      compiled_template: &cache.compiled_template,
      path_data: PathData::default()
        .filename(&self.relative_resource)
        .chunk_name(&cache.chunk_name)
        .hash(hash)
        .content_hash(&cache.content_hash)
        .id(cache.module_id.as_ref()),
      file_replacements: &cache.file_replacements,
      local,
      local_ident_hash,
      unique_name: &output.unique_name,
      folder: &cache.folder,
    }
    .render_local_ident_name();
    match prefix_leading_digit_or_dashes(&local_ident) {
      Cow::Borrowed(_) => local_ident,
      Cow::Owned(prefixed) => prefixed,
    }
  }

  pub fn has_id_placeholder(&self) -> bool {
    self
      .render_cache
      .get()
      .is_some_and(LocalIdentRenderCache::has_id_placeholder)
  }
}

pub(crate) fn replace_css_module_id_placeholder<'a, 'id>(
  local_ident: &'a str,
  get_prepared_module_id: impl FnOnce() -> &'id str,
) -> Cow<'a, str> {
  let mut prefix_len = 0;
  while local_ident[prefix_len..].starts_with("--") {
    prefix_len += 2;
  }
  let body = &local_ident[prefix_len..];
  if body.len() < CSS_MODULE_ID_PLACEHOLDER.len() {
    return Cow::Borrowed(local_ident);
  }
  let replaced =
    CSS_MODULE_ID_MATCHER.replace_with(body, || Cow::Borrowed(get_prepared_module_id()));
  let Cow::Owned(replaced) = replaced else {
    return Cow::Borrowed(local_ident);
  };
  let normalized = prefix_leading_digit_or_dashes(&replaced);
  if prefix_len == 0 {
    return match normalized {
      Cow::Borrowed(_) => Cow::Owned(replaced),
      Cow::Owned(normalized) => Cow::Owned(normalized),
    };
  }
  let mut result = String::with_capacity(prefix_len + normalized.len());
  result.push_str(&local_ident[..prefix_len]);
  result.push_str(&normalized);
  Cow::Owned(result)
}

pub(crate) fn prepared_css_module_id_for_local_ident(
  compilation: &Compilation,
  module: &dyn Module,
) -> String {
  let module_id = css_module_id_for_local_ident(compilation, module);
  prepare_css_module_id(&module_id).into_owned()
}

fn css_module_id_for_local_ident<'a>(
  compilation: &'a Compilation,
  module: &dyn Module,
) -> Cow<'a, str> {
  if compilation.options.optimization.module_ids.is_named()
    && let Some(normal_module) = module.downcast_ref::<NormalModule>()
  {
    let source_resource = local_ident_source_resource(
      normal_module.resource_resolved_data(),
      normal_module.match_resource(),
    );
    return Cow::Owned(make_paths_relative(
      &compilation.options.context,
      source_resource,
    ));
  }

  Cow::Borrowed(
    ChunkGraph::get_module_id(&compilation.module_ids_artifact, module.identifier())
      .expect("css module should have module id when rendering local ident")
      .as_str(),
  )
}

fn prepare_css_module_id(v: &str) -> Cow<'_, str> {
  let trimmed = v.trim_start_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
  let is_valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'_' | b'-');
  if trimmed.bytes().all(is_valid) {
    return Cow::Borrowed(trimmed);
  }
  let mut out = String::with_capacity(trimmed.len());
  let mut in_invalid_run = false;
  for byte in trimmed.bytes() {
    if is_valid(byte) {
      out.push(byte as char);
      in_invalid_run = false;
    } else if !in_invalid_run {
      out.push('_');
      in_invalid_run = true;
    }
  }
  Cow::Owned(out)
}

struct LocalIdentNameRenderOptions<'a> {
  compiled_template: &'a CompiledStringTemplate<'static>,
  path_data: PathData<'a>,
  /// Replacements shared by every local ident of the module.
  file_replacements: &'a FileReplacements,
  local: &'a str,
  local_ident_hash: &'a str,
  unique_name: &'a str,
  folder: &'a str,
}

impl LocalIdentNameRenderOptions<'_> {
  pub fn render_local_ident_name(self) -> String {
    self
      .compiled_template
      .render_with_path_data_and_replacements(
        self.path_data,
        self.file_replacements,
        None,
        |placeholder| match placeholder.kind() {
          PlaceholderKind::FullHash => Some(Cow::Borrowed(self.local_ident_hash)),
          PlaceholderKind::UniqueName => Some(Cow::Borrowed(self.unique_name)),
          PlaceholderKind::Local => Some(Cow::Borrowed(self.local)),
          PlaceholderKind::Folder => Some(Cow::Borrowed(self.folder)),
          _ => None,
        },
      )
  }
}

pub(crate) fn export_locals_convention(
  key: &str,
  locals_convention: CssExportsConvention,
) -> impl Iterator<Item = String> {
  let original = locals_convention.as_is().then_some(key);
  let camel_case = locals_convention.camel_case().then_some(key);
  let dashes = locals_convention.dashes().then_some(key);
  original
    .into_iter()
    .map(str::to_owned)
    .chain(camel_case.into_iter().map(|key| key.to_lower_camel_case()))
    .chain(dashes.into_iter().map(|key| key.to_kebab_case()))
}

pub fn css_parsing_traceable_error(
  source_code: &str,
  start: css_module_lexer::Pos,
  end: css_module_lexer::Pos,
  message: impl Into<String>,
  severity: Severity,
) -> Error {
  let mut error = Error::from_string(
    Some(source_code.to_owned()),
    start as usize,
    end as usize,
    match severity {
      Severity::Error => "CSS parse error".to_string(),
      Severity::Warning => "CSS parse warning".to_string(),
    },
    message.into(),
  );
  error.severity = severity;
  error
}

pub fn replace_module_request_prefix<'s>(
  specifier: &'s str,
  diagnostics: &mut Vec<Diagnostic>,
  source_code: &str,
  start: css_module_lexer::Pos,
  end: css_module_lexer::Pos,
) -> &'s str {
  if let Some(specifier) = specifier.strip_prefix('~') {
    let mut error = css_parsing_traceable_error(
      source_code,
      start,
      end,
      "'@import' or 'url()' with a request starts with '~' is deprecated.".to_string(),
      Severity::Warning,
    );
    error.help = Some("Remove '~' from the request.".into());
    diagnostics.push(error.into());
    specifier
  } else {
    specifier
  }
}
