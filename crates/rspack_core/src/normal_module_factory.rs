use std::{
  borrow::Cow,
  fmt::Write,
  sync::{Arc, UniqueArc},
};

use derive_more::Debug;
use rspack_error::{Result, error};
use rspack_hook::define_hook;
use rspack_loader_runner::{
  Loader, LoaderMetadata, LoaderMetadataList, Scheme, get_scheme, parse_resource,
};
use rspack_paths::InternedPathSet;
use rspack_util::identifier::split_at_query_mark;
use smallvec::SmallVec;

use crate::{
  BoxLoader, BoxModule, CompilerOptions, Context, Dependency, DependencyType, FactoryMeta,
  FuncUseCtx, ImportPhase, InlineLoader, MatchContext, MatchResource, ModuleExt, ModuleFactory,
  ModuleFactoryCreateData, ModuleFactoryResult, ModuleIdentifier, ModuleLayer, ModuleOptions,
  ModuleRuleEffectIndices, ModuleRuleEnforce, ModuleRuleOptions, ModuleRuleUse,
  ModuleRuleUseLoader, ModuleType, ParserAndGenerator, ParserOptions, RawModule, Request,
  RequestTarget, ResolveArgs, ResolveResult, Resolver, ResolverFactory, ResourceData,
  ResourceRequest, RuleLoaderMode, RunnerContext, RuntimeGlobals, SharedPluginDriver,
  diagnostics::EmptyDependency, module_rules_matcher, request::loader_ident, resolve,
};

define_hook!(NormalModuleFactoryBeforeResolve: SeriesBail(data: &mut ModuleFactoryCreateData) -> bool,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryFactorize: SeriesBail(data: &mut ModuleFactoryCreateData) -> BoxModule,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryResolve: SeriesBail(data: &mut ModuleFactoryCreateData) -> NormalModuleFactoryResolveResult,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryResolveForScheme: SeriesBail(data: &mut ModuleFactoryCreateData, resource_data: &mut ResourceData, for_name: &Scheme) -> bool,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryResolveInScheme: SeriesBail(data: &mut ModuleFactoryCreateData, resource_data: &mut ResourceData, for_name: &Scheme) -> bool,tracing=false);
define_hook!(NormalModuleFactoryAfterResolve: SeriesBail(data: &mut ModuleFactoryCreateData, create_data: &mut NormalModuleCreateData) -> bool,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryCreateModule: SeriesBail(data: &mut ModuleFactoryCreateData, create_data: &mut NormalModuleCreateData) -> BoxModule,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryCreateModuleClass: SyncBail(create_data: &mut Option<NormalModuleCreateData>, resolve_data: &ModuleFactoryCreateData) -> BoxModule,tracing=false);
define_hook!(NormalModuleFactoryModule: Series(data: &mut ModuleFactoryCreateData, module_data: &NormalModuleFactoryModuleData<'_>, module: &mut BoxModule),tracing=false);
define_hook!(NormalModuleFactoryParser: Sync(module_type: &ModuleType, parser: &mut Box<dyn ParserAndGenerator>, parser_options: Option<&ParserOptions>),tracing=false);
define_hook!(NormalModuleFactoryResolveLoader: SeriesBail(context: &Context, resolver: &Resolver, l: &ModuleRuleUseLoader, data: &mut ModuleFactoryCreateData) -> BoxLoader,tracing=false);
define_hook!(NormalModuleFactoryAfterFactorize: Sync(data: &mut ModuleFactoryCreateData, module: &mut BoxModule),tracing=false);

pub enum NormalModuleFactoryResolveResult {
  Module(BoxModule),
}

/// Original resolution and rule settings, even if a `module` tap replaces the module.
#[derive(Debug)]
pub struct NormalModuleFactoryModuleData<'a> {
  pub resource_data: &'a ResourceData,
  pub side_effects: Option<bool>,
}

#[derive(Debug, Default)]
pub struct NormalModuleFactoryHooks {
  pub before_resolve: NormalModuleFactoryBeforeResolveHook,
  pub factorize: NormalModuleFactoryFactorizeHook,
  pub resolve: NormalModuleFactoryResolveHook,
  pub resolve_for_scheme: NormalModuleFactoryResolveForSchemeHook,
  pub resolve_in_scheme: NormalModuleFactoryResolveInSchemeHook,
  pub after_resolve: NormalModuleFactoryAfterResolveHook,
  pub create_module: NormalModuleFactoryCreateModuleHook,
  /// Only take the creation data when returning a module.
  pub create_module_class: NormalModuleFactoryCreateModuleClassHook,
  pub module: NormalModuleFactoryModuleHook,
  pub parser: NormalModuleFactoryParserHook,
  /// Webpack resolves loaders in `NormalModuleFactory`,
  /// Rspack resolves it when normalizing configuration.
  /// So this hook is used to resolve inline loader (inline loader requests).
  // should move to ResolverFactory?
  pub resolve_loader: NormalModuleFactoryResolveLoaderHook,
  pub after_factorize: NormalModuleFactoryAfterFactorizeHook,
}

#[derive(Debug)]
pub struct NormalModuleFactory {
  options: Arc<CompilerOptions>,
  loader_resolver: Arc<Resolver>,
  plugin_driver: SharedPluginDriver,
}

#[async_trait::async_trait]
impl ModuleFactory for NormalModuleFactory {
  async fn create(&self, data: &mut ModuleFactoryCreateData) -> Result<ModuleFactoryResult> {
    if let Some(before_resolve_data) = self.before_resolve(data).await? {
      return Ok(before_resolve_data);
    }
    let mut factory_result = self.factorize(data).await?;

    if let Some(module) = &mut factory_result.module {
      self
        .plugin_driver
        .normal_module_factory_hooks
        .after_factorize
        .call(data, module)?;
    }

    Ok(factory_result)
  }
}

impl NormalModuleFactory {
  pub fn new(
    options: Arc<CompilerOptions>,
    loader_resolver_factory: Arc<ResolverFactory>,
    plugin_driver: SharedPluginDriver,
  ) -> Self {
    Self::new_with_loader_resolver(
      options,
      loader_resolver_factory.get_loader_resolver(),
      plugin_driver,
    )
  }

  pub(crate) fn new_with_loader_resolver(
    options: Arc<CompilerOptions>,
    loader_resolver: Arc<Resolver>,
    plugin_driver: SharedPluginDriver,
  ) -> Self {
    Self {
      options,
      loader_resolver,
      plugin_driver,
    }
  }

  async fn before_resolve(
    &self,
    data: &mut ModuleFactoryCreateData,
  ) -> Result<Option<ModuleFactoryResult>> {
    if let Some(false) = self
      .plugin_driver
      .normal_module_factory_hooks
      .before_resolve
      .call(data)
      .await?
    {
      // ignored
      // See https://github.com/webpack/webpack/blob/6be4065ade1e252c1d8dcba4af0f43e32af1bdc1/lib/NormalModuleFactory.js#L798
      return Ok(Some(ModuleFactoryResult::default()));
    }

    Ok(None)
  }

  async fn resolve_normal_module(
    &self,
    data: &mut ModuleFactoryCreateData,
  ) -> Result<Option<ModuleFactoryResult>> {
    let dependency = data.dependencies[0]
      .as_module_dependency()
      .expect("should be module dependency");
    let dependency_type = *dependency.dependency_type();
    let dependency_category = *dependency.category();
    let dependency_range = dependency.range();
    let dependency_optional = dependency.get_optional();
    let dependency_phase = dependency.get_phase();

    let importer = data.issuer_identifier;
    let raw_request = data.request.clone();

    let plugin_driver = &self.plugin_driver;
    let loader_resolver = &self.loader_resolver;

    let context_scheme = get_scheme(data.context.as_str());
    let scheme_resource;
    let (resource, rule_loader_mode, inline_loaders) = if context_scheme.is_none() {
      if raw_request.is_empty() {
        return Err(EmptyDependency::new(dependency_range).into());
      }
      (
        raw_request.resource(),
        raw_request.rule_loader_mode(),
        raw_request.inline_loaders(),
      )
    } else {
      // Inside a scheme, '!' belongs to the resource, even after a match resource.
      scheme_resource = ResourceRequest::parse(raw_request.without_match_resource());
      (&scheme_resource, RuleLoaderMode::All, &[][..])
    };
    let unresolved_resource = resource.as_str();
    let match_resource = raw_request.match_resource();
    let match_resource_data =
      match_resource.map(|resource| resource.to_resource_data(&data.context));
    let loader_context = (!inline_loaders.is_empty()).then(|| data.context.clone());
    let resource_data = if !resource.scheme().is_none() {
      // resource with scheme
      let mut resource_data =
        UniqueArc::new(ResourceData::parse_raw(unresolved_resource.to_owned()));
      plugin_driver
        .normal_module_factory_hooks
        .resolve_for_scheme
        .call(data, &mut resource_data, resource.scheme())
        .await?;
      resource_data
    } else if !context_scheme.is_none()
      // resource within scheme
      && let Some(resource_data) = {
        let mut resource_data =
          UniqueArc::new(ResourceData::parse_raw(unresolved_resource.to_owned()));
        let handled = plugin_driver
          .normal_module_factory_hooks
          .resolve_in_scheme
          .call(data, &mut resource_data, &context_scheme)
          .await?
          .unwrap_or_default();
        handled.then_some(resource_data)
      }
    {
      resource_data
    } else {
      // resource without scheme and without path
      if matches!(resource.target(), Some(RequestTarget::Empty)) {
        UniqueArc::new(ResourceData::parse_raw(unresolved_resource.to_owned()))
      } else {
        // resource without scheme and with path
        let resolve_args = ResolveArgs {
          importer: importer.as_ref(),
          issuer: data.issuer.as_deref(),
          context: if !context_scheme.is_none() {
            &self.options.context
          } else {
            &data.context
          },
          specifier: unresolved_resource,
          dependency_type: &dependency_type,
          dependency_category: &dependency_category,
          span: dependency_range,
          resolve_options: data.resolve_options.clone(),
          resolve_to_context: false,
          optional: dependency_optional,
        };

        let (resource_data, resolve_dependencies) = resolve(resolve_args, plugin_driver).await;
        merge_resolve_dependencies(
          &mut data.file_dependencies,
          resolve_dependencies.file_dependencies,
        );
        merge_resolve_dependencies(
          &mut data.missing_dependencies,
          resolve_dependencies.missing_dependencies,
        );

        match resource_data {
          Ok(ResolveResult::Resource(resource)) => UniqueArc::new(resource.into()),
          Ok(ResolveResult::Ignored) => {
            let ident = format!("{}/{unresolved_resource}", data.context);

            let raw_module = if matches!(
              dependency_type,
              DependencyType::CssUrl | DependencyType::NewUrl
            ) {
              // use RawModule instead of RawDataUrlModule
              // Keep ignored assets separate from ignored JS modules in the graph and cache.
              RawModule::new(
                r#"/* (ignored-asset) */
module.exports = "data:,";
"#
                .to_owned(),
                ModuleIdentifier::from(format!("ignored-asset|{ident}")),
                format!("{} (ignored-asset)", data.request),
                RuntimeGlobals::MODULE,
              )
              .boxed()
            } else {
              RawModule::new(
                "/* (ignored) */".to_owned(),
                ModuleIdentifier::from(format!("ignored|{ident}")),
                format!("{} (ignored)", data.request),
                Default::default(),
              )
              .boxed()
            };

            raw_module.set_factory_meta(FactoryMeta {
              side_effect_free: Some(true),
            });

            return Ok(Some(ModuleFactoryResult::new_with_module(raw_module)));
          }
          Err(err) => return Err(err),
        }
      }
    };

    let match_module_type = match_resource.and_then(MatchResource::module_type);
    let effect_indices = if match_module_type.is_some() {
      ModuleRuleEffectIndices::new()
    } else {
      self
        .match_rule_effects(
          match_resource_data.as_ref().unwrap_or(&resource_data),
          data.dependencies[0].as_ref(),
          data.issuer.as_deref(),
          data.issuer_layer.as_deref(),
        )
        .await?
    };
    let module_options = &self.options.module;
    let mut resolved_inline_loaders =
      SmallVec::<[ResolvedLoader; 1]>::with_capacity(inline_loaders.len());
    if let Some(context) = loader_context {
      for inline_loader in inline_loaders {
        let loader = resolve_inline_loader(inline_loader, module_options);
        let resolved = resolve_each_with_resolved_metadata(
          plugin_driver,
          &context,
          loader_resolver,
          &loader,
          data,
        )
        .await?;
        resolved_inline_loaders.push(resolved);
      }
    }

    let resource = resource_data.resource();
    let user_request = stringify_resolved_loaders_and_resource(
      match_resource
        .zip(match_resource_data.as_ref())
        .map(|(raw, data)| (data.resource(), raw.type_suffix())),
      &resolved_inline_loaders,
      resource,
    );

    let resolved_loaders: Vec<ResolvedLoader> = {
      let mut pre_loaders: SmallVec<[Cow<'_, [ModuleRuleUseLoader]>; 2]> = SmallVec::new();
      let mut post_loaders: SmallVec<[Cow<'_, [ModuleRuleUseLoader]>; 2]> = SmallVec::new();
      let mut normal_loaders: SmallVec<[Cow<'_, [ModuleRuleUseLoader]>; 2]> = SmallVec::new();
      let mut pre_len = 0usize;
      let mut post_len = 0usize;
      let mut normal_len = 0usize;

      for &idx in &effect_indices {
        let effect = &self.options.module.effects[idx];
        let rule_use = match &effect.r#use {
          ModuleRuleUse::Array(array_use) => {
            if array_use.is_empty() {
              continue;
            }
            Cow::Borrowed(array_use.as_slice())
          }
          ModuleRuleUse::Func(func_use) => {
            let resource_data_for_rules = match_resource_data.as_ref().unwrap_or(&resource_data);
            let context = FuncUseCtx {
              // align with webpack https://github.com/webpack/webpack/blob/899f06934391baede59da3dcd35b5ef51c675dbe/lib/NormalModuleFactory.js#L576
              resource: resource_data_for_rules
                .path()
                .map(|path| path.as_str().to_owned()),
              resource_query: resource_data_for_rules.query().map(|q| q.to_owned()),
              resource_fragment: resource_data_for_rules.fragment().map(|f| f.to_owned()),
              real_resource: resource_data.path().map(|path| path.as_str().to_owned()),
              issuer: data.issuer.clone(),
              issuer_layer: data.issuer_layer.clone(),
            };
            let uses = func_use(context).await?;
            if uses.is_empty() {
              continue;
            }
            for loader in &uses {
              module_options.record_dynamic_loader_reference(loader);
            }
            Cow::Owned(uses)
          }
        };

        if !rule_loader_mode.includes(&effect.enforce) {
          continue;
        }
        match effect.enforce {
          ModuleRuleEnforce::Pre => {
            pre_len += rule_use.len();
            pre_loaders.push(rule_use);
          }
          ModuleRuleEnforce::Normal => {
            normal_len += rule_use.len();
            normal_loaders.push(rule_use);
          }
          ModuleRuleEnforce::Post => {
            post_len += rule_use.len();
            post_loaders.push(rule_use);
          }
        }
      }

      let mut all_loaders =
        Vec::with_capacity(pre_len + post_len + normal_len + resolved_inline_loaders.len());

      for l in post_loaders.iter().flat_map(|loaders| loaders.iter()) {
        all_loaders.push(
          resolve_each_with_metadata(
            plugin_driver,
            &self.options.context,
            loader_resolver,
            l,
            module_options,
            data,
          )
          .await?,
        )
      }

      // With matchResource, inline loaders follow the normal loaders.
      if match_resource_data.is_none() {
        all_loaders.extend(resolved_inline_loaders.drain(..));
      }

      for l in normal_loaders.iter().flat_map(|loaders| loaders.iter()) {
        all_loaders.push(
          resolve_each_with_metadata(
            plugin_driver,
            &self.options.context,
            loader_resolver,
            l,
            module_options,
            data,
          )
          .await?,
        )
      }

      all_loaders.extend(resolved_inline_loaders);

      for l in pre_loaders.iter().flat_map(|loaders| loaders.iter()) {
        all_loaders.push(
          resolve_each_with_metadata(
            plugin_driver,
            &self.options.context,
            loader_resolver,
            l,
            module_options,
            data,
          )
          .await?,
        )
      }

      all_loaders
    };

    let request = stringify_resolved_loaders_and_resource(None, &resolved_loaders, resource)
      .unwrap_or_else(|| resource.to_owned());
    let has_metadata = resolved_loaders
      .iter()
      .any(|resolved| resolved.metadata.is_some());
    let loader_metadata: Option<LoaderMetadataList> = has_metadata.then(|| {
      resolved_loaders
        .iter()
        .map(|resolved| resolved.metadata.clone())
        .collect::<Vec<_>>()
        .into_boxed_slice()
    });
    let loaders = resolved_loaders
      .into_iter()
      .map(|resolved| resolved.loader)
      .collect();

    let mut rule_module_type = None;
    let mut resolved_module_layer = data.issuer_layer.as_ref();
    let mut resolved_side_effects = None;
    let mut resolved_extract_source_map = None;
    for &idx in &effect_indices {
      let effect = &self.options.module.effects[idx];
      rule_module_type = effect.r#type.or(rule_module_type);
      resolved_module_layer = effect.layer.as_ref().or(resolved_module_layer);
      resolved_side_effects = effect.side_effects.or(resolved_side_effects);
      resolved_extract_source_map = effect.extract_source_map.or(resolved_extract_source_map);
    }
    // Like webpack, `!!` also disables Rule.type, but preserves an explicit matchResource type.
    let resolved_module_type = if rule_loader_mode == RuleLoaderMode::None {
      match_module_type
    } else {
      rule_module_type.or(match_module_type)
    }
    .unwrap_or(ModuleType::JsAuto);
    let resolved_module_layer = resolved_module_layer.cloned();
    let rule_options = self
      .options
      .module
      .get_rule_options(&effect_indices, resolved_module_type);
    let mut resolved_parser_and_generator = plugin_driver
      .registered_parser_and_generator_builder
      .get(&resolved_module_type)
      .ok_or_else(|| {
        error!(
          "No parser registered for '{}'",
          resolved_module_type.as_str()
        )
      })?(
      rule_options.parser.as_deref(),
      rule_options.generator.as_deref(),
    );
    let hooks = &plugin_driver.normal_module_factory_hooks;
    hooks.parser.call(
      &resolved_module_type,
      &mut resolved_parser_and_generator,
      rule_options.parser.as_deref(),
    )?;

    let mut create_data = NormalModuleCreateData {
      raw_request,
      request,
      user_request,
      module_type: resolved_module_type,
      layer: resolved_module_layer,
      import_phase: dependency_phase,
      match_resource: match_resource_data.map(Box::new),
      side_effects: resolved_side_effects,
      context: resource_data.context().map(Context::from),
      resource_resolve_data: UniqueArc::into_arc(resource_data),
      parser_and_generator: resolved_parser_and_generator,
      rule_options,
      effect_indices,
      loaders,
      loader_metadata,
      extract_source_map: resolved_extract_source_map,
    };
    if let Some(false) = hooks.after_resolve.call(data, &mut create_data).await? {
      return Ok(Some(ModuleFactoryResult::default()));
    }

    let created_module = hooks.create_module.call(data, &mut create_data).await?;
    let resource_data = Arc::clone(&create_data.resource_resolve_data);
    let module_data = NormalModuleFactoryModuleData {
      resource_data: &resource_data,
      side_effects: create_data.side_effects,
    };

    let mut module = if let Some(module) = created_module {
      module
    } else {
      let module_type = create_data.module_type;
      let mut create_data = Some(create_data);
      match hooks.create_module_class.call(&mut create_data, data)? {
        Some(module) => module,
        None if create_data.is_none() => {
          return Err(error!(
            "Module creator for '{module_type}' consumed the creation data without returning a module"
          ));
        }
        None => return Err(error!("No module creator registered for '{module_type}'")),
      }
    };

    hooks.module.call(data, &module_data, &mut module).await?;

    Ok(Some(ModuleFactoryResult::new_with_module(module)))
  }

  async fn match_rule_effects(
    &self,
    resource_data: &ResourceData,
    dependency: &dyn Dependency,
    issuer: Option<&str>,
    issuer_layer: Option<&str>,
  ) -> Result<ModuleRuleEffectIndices> {
    let mut effect_indices = ModuleRuleEffectIndices::new();
    let match_ctx = MatchContext {
      resource_data,
      issuer,
      issuer_layer,
      dependency: *dependency.category(),
      phase: dependency.get_phase(),
      attributes: dependency.get_attributes(),
    };
    module_rules_matcher(&self.options.module.rules, &match_ctx, &mut effect_indices).await?;
    Ok(effect_indices)
  }

  async fn factorize(&self, data: &mut ModuleFactoryCreateData) -> Result<ModuleFactoryResult> {
    if let Some(result) = self
      .plugin_driver
      .normal_module_factory_hooks
      .factorize
      .call(data)
      .await?
    {
      return Ok(ModuleFactoryResult::new_with_module(result));
    }

    if let Some(result) = self
      .plugin_driver
      .normal_module_factory_hooks
      .resolve
      .call(data)
      .await?
    {
      let NormalModuleFactoryResolveResult::Module(result) = result;
      return Ok(ModuleFactoryResult::new_with_module(result));
    }

    if let Some(result) = self.resolve_normal_module(data).await? {
      return Ok(result);
    }

    Err(error!(
      "Failed to factorize module, neither hook nor factorize method returns"
    ))
  }
}

fn merge_resolve_dependencies(target: &mut InternedPathSet, resolved: InternedPathSet) {
  // Hooks may have added dependencies before resolution.
  if target.is_empty() {
    *target = resolved;
  } else {
    target.extend(resolved);
  }
}

async fn resolve_each(
  plugin_driver: &SharedPluginDriver,
  context: &Context,
  loader_resolver: &Resolver,
  l: &ModuleRuleUseLoader,
  data: &mut ModuleFactoryCreateData,
) -> Result<Arc<dyn Loader<RunnerContext>>> {
  plugin_driver
    .normal_module_factory_hooks
    .resolve_loader
    .call(context, loader_resolver, l, data)
    .await?
    .ok_or_else(|| error!("Can't resolve loader '{}' in '{context}'", l.loader))
}

struct ResolvedLoader {
  loader: BoxLoader,
  metadata: Option<Arc<LoaderMetadata>>,
}

fn stringify_resolved_loaders_and_resource(
  match_resource: Option<(&str, &str)>,
  loaders: &[ResolvedLoader],
  resource: &str,
) -> Option<String> {
  if loaders.is_empty() && match_resource.is_none() {
    return None;
  }
  let size = match_resource.map_or(0, |(path, suffix)| path.len() + suffix.len() + "!=!".len())
    + loaders
      .iter()
      .map(|resolved| resolved.loader.request().len() + 1)
      .sum::<usize>()
    + resource.len();
  let mut request = String::with_capacity(size);
  if let Some((match_resource, type_suffix)) = match_resource {
    request.push_str(match_resource);
    request.push_str(type_suffix);
    request.push_str("!=!");
  }
  for resolved in loaders {
    write!(request, "{}!", resolved.loader.request()).expect("infallible write to String");
  }
  request.push_str(resource);
  Some(request)
}

fn resolve_inline_loader<'a>(
  loader: &InlineLoader,
  module_options: &'a ModuleOptions,
) -> Cow<'a, ModuleRuleUseLoader> {
  let reference = loader
    .ident()
    .and_then(|ident| module_options.get_loader_reference(ident.as_ref()));
  let (options, metadata) = match reference {
    Some(reference) if loader.matches(&reference.loader) => return reference,
    Some(reference) => (reference.options.clone(), reference.metadata.clone()),
    None => (None, None),
  };
  Cow::Owned(ModuleRuleUseLoader::new(
    loader.to_string(),
    options,
    metadata,
  ))
}

fn resolve_loader_reference<'a>(
  loader: &'a ModuleRuleUseLoader,
  module_options: &'a ModuleOptions,
) -> Cow<'a, ModuleRuleUseLoader> {
  if loader.ident.is_some() {
    return Cow::Borrowed(loader);
  }
  let (_, query) = split_at_query_mark(&loader.loader);
  let Some(reference) =
    loader_ident(query).and_then(|ident| module_options.get_loader_reference(ident.as_ref()))
  else {
    return Cow::Borrowed(loader);
  };
  if reference.loader == loader.loader && loader.metadata.is_none() {
    return reference;
  }
  // For bare `??ident` builtin rule consumers, JS config normalization still populates
  // default builtin options on `loader.options`; prefer the referenced definition's options
  // when present and fall back to `loader.options` otherwise.
  let options = reference.options.clone().or_else(|| loader.options.clone());
  let metadata = loader
    .metadata
    .as_ref()
    .or(reference.metadata.as_ref())
    .cloned();
  Cow::Owned(ModuleRuleUseLoader::new(
    loader.loader.clone(),
    options,
    metadata,
  ))
}

async fn resolve_each_with_resolved_metadata(
  plugin_driver: &SharedPluginDriver,
  context: &Context,
  loader_resolver: &Resolver,
  loader: &ModuleRuleUseLoader,
  data: &mut ModuleFactoryCreateData,
) -> Result<ResolvedLoader> {
  let resolved = resolve_each(plugin_driver, context, loader_resolver, loader, data).await?;
  Ok(ResolvedLoader {
    loader: resolved,
    metadata: loader.metadata.clone(),
  })
}

async fn resolve_each_with_metadata(
  plugin_driver: &SharedPluginDriver,
  context: &Context,
  loader_resolver: &Resolver,
  loader: &ModuleRuleUseLoader,
  module_options: &ModuleOptions,
  data: &mut ModuleFactoryCreateData,
) -> Result<ResolvedLoader> {
  let loader = resolve_loader_reference(loader, module_options);
  resolve_each_with_resolved_metadata(plugin_driver, context, loader_resolver, &loader, data).await
}

#[derive(Debug)]
pub struct NormalModuleCreateData {
  pub raw_request: Request,
  pub request: String,
  /// Absent when the original resource itself is the user request.
  pub user_request: Option<String>,
  pub module_type: ModuleType,
  pub layer: Option<ModuleLayer>,
  pub import_phase: ImportPhase,
  pub(crate) resource_resolve_data: Arc<ResourceData>,
  pub match_resource: Option<Box<ResourceData>>,
  pub context: Option<Context>,
  #[debug(skip)]
  pub loaders: Vec<BoxLoader>,
  pub loader_metadata: Option<LoaderMetadataList>,
  pub parser_and_generator: Box<dyn ParserAndGenerator>,
  pub rule_options: Arc<ModuleRuleOptions>,
  pub effect_indices: ModuleRuleEffectIndices,
  pub side_effects: Option<bool>,
  pub extract_source_map: Option<bool>,
}

impl NormalModuleCreateData {
  pub fn resource_resolve_data(&self) -> &ResourceData {
    &self.resource_resolve_data
  }

  pub fn update_resource_data(&mut self, new_resource: String) {
    if self.resource_resolve_data.resource() == new_resource {
      return;
    }
    self
      .user_request
      .get_or_insert_with(|| self.resource_resolve_data.resource().to_owned());
    let parsed = parse_resource(&new_resource);
    Arc::make_mut(&mut self.resource_resolve_data).update(
      new_resource,
      Some(parsed.path),
      parsed.query,
      parsed.fragment,
    );
  }
}
