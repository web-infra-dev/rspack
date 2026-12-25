use std::{
  borrow::Cow,
  sync::{Arc, LazyLock, UniqueArc},
};

use memchr::{memchr, memmem, memrchr};
use rspack_error::{Result, error};
use rspack_hook::define_hook;
use rspack_loader_runner::{
  Loader, LoaderMetadata, LoaderMetadataList, Scheme, get_scheme, parse_resource,
};
use rspack_paths::{InternedPath, InternedPathSet, Utf8PathExt};
use rspack_util::{
  concat_string,
  fx_hash::FxDashMap,
  identifier::{split_resource, strip_zero_width_space_for_fragment},
};
use smallvec::SmallVec;

use crate::{
  BoxLoader, BoxModule, CompilerOptions, Context, Dependency, DependencyType, FactoryMeta,
  FuncUseCtx, ImportPhase, MatchContext, ModuleExt, ModuleFactory, ModuleFactoryCreateData,
  ModuleFactoryResult, ModuleIdentifier, ModuleLayer, ModuleOptions, ModuleRuleEffectIndices,
  ModuleRuleEnforce, ModuleRuleUse, ModuleRuleUseLoader, ModuleType, ParserAndGenerator,
  ParserOptions, RawModule, ResolveArgs, ResolveResult, ResolvedModuleEffect, Resolver,
  ResolverFactory, ResourceData, RunnerContext, RuntimeGlobals, SharedPluginDriver,
  diagnostics::EmptyDependency, module_rules_matcher, resolve,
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

#[derive(Debug, PartialEq, Eq, Hash)]
struct RuleEffectCacheKey {
  effect_indices: ModuleRuleEffectIndices,
  module_type: ModuleType,
  no_auto_loaders: bool,
  no_pre_auto_loaders: bool,
  no_pre_post_auto_loaders: bool,
}

#[derive(Debug)]
struct CachedRuleEffect {
  effect: Arc<ResolvedModuleEffect>,
  /// Pre-formatted loader request prefix (`""` or `"{loader1}!{loader2}!"`) for modules without inline loaders.
  request_prefix: Box<str>,
  /// Preserves watch dependencies recorded during loader resolution (e.g. `JsLoaderRspackPlugin::resolve_loader`).
  file_dependencies: Box<[InternedPath]>,
  missing_dependencies: Box<[InternedPath]>,
}

#[derive(Debug)]
pub struct NormalModuleFactory {
  options: Arc<CompilerOptions>,
  loader_resolver: Arc<Resolver>,
  plugin_driver: SharedPluginDriver,
  rule_effect_cache: FxDashMap<RuleEffectCacheKey, Arc<CachedRuleEffect>>,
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

const HYPHEN: char = '-';
const EXCLAMATION: char = '!';
const DOT: char = '.';
const SLASH: char = '/';
const QUESTION_MARK: char = '?';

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
      rule_effect_cache: Default::default(),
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

    let context = data.context.clone();

    let plugin_driver = &self.plugin_driver;
    let loader_resolver = &self.loader_resolver;

    let mut match_resource_data = None;
    let mut match_module_type = None;
    let mut inline_loaders = vec![];
    let mut no_pre_auto_loaders = false;
    let mut no_auto_loaders = false;
    let mut no_pre_post_auto_loaders = false;

    let mut scheme = get_scheme(&raw_request);
    let context_scheme = get_scheme(context.as_str());
    let mut unresolved_resource = raw_request.as_str();
    // Only match resources and inline loaders can change the request here.
    // Empty requests still need the validation below.
    if scheme.is_none() && (raw_request.is_empty() || raw_request.contains(EXCLAMATION)) {
      let mut request_without_match_resource = raw_request.as_str();
      request_without_match_resource = {
        if let Some((resource, full_matched)) = match_resource(request_without_match_resource) {
          let match_resource = {
            let mut chars = resource.chars();
            let first_char = chars.next();
            let second_char = chars.next();

            if matches!(first_char, Some(DOT))
              && (matches!(second_char, Some(SLASH))
                || (matches!(second_char, Some(DOT)) && matches!(chars.next(), Some(SLASH))))
            {
              // if matchResources startsWith ../ or ./
              data
                .context
                .as_path()
                .join(resource)
                .absolutize()
                .into_owned()
                .into_string()
            } else {
              resource.to_owned()
            }
          };

          match_resource_data = Some(ResourceData::parse_match_resource(match_resource));

          // e.g. ./index.js!=!
          let whole_matched = full_matched;

          match request_without_match_resource
            .char_indices()
            .nth(whole_matched.chars().count())
          {
            Some((pos, _)) => {
              let request = &request_without_match_resource[pos..];
              scheme = get_scheme(request);
              request
            }
            None => {
              unreachable!("Invalid dependency: {:?}", &data.dependencies[0])
            }
          }
        } else {
          request_without_match_resource
        }
      };

      if scheme.is_none() && context_scheme.is_none() {
        let mut request = request_without_match_resource.chars();
        let first_char = request.next();
        let second_char = request.next();

        if first_char.is_none() {
          return Err(EmptyDependency::new(dependency_range).into());
        }

        // See: https://webpack.js.org/concepts/loaders/#inline
        no_pre_auto_loaders =
          matches!(first_char, Some(HYPHEN)) && matches!(second_char, Some(EXCLAMATION));
        no_auto_loaders = no_pre_auto_loaders || matches!(first_char, Some(EXCLAMATION));
        no_pre_post_auto_loaders =
          matches!(first_char, Some(EXCLAMATION)) && matches!(second_char, Some(EXCLAMATION));

        let request = match request_without_match_resource.char_indices().nth({
          if no_pre_auto_loaders || no_pre_post_auto_loaders {
            2
          } else if no_auto_loaders {
            1
          } else {
            0
          }
        }) {
          Some((pos, _)) => &request_without_match_resource[pos..],
          None => request_without_match_resource,
        };
        (inline_loaders, unresolved_resource) = split_loader_request(request);
        scheme = get_scheme(unresolved_resource);
      } else {
        unresolved_resource = request_without_match_resource;
      }
    }

    let resource_data = if !scheme.is_none() {
      // resource with scheme
      let mut resource_data =
        UniqueArc::new(ResourceData::parse_raw(unresolved_resource.to_owned()));
      plugin_driver
        .normal_module_factory_hooks
        .resolve_for_scheme
        .call(data, &mut resource_data, &scheme)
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
      if unresolved_resource.is_empty() || unresolved_resource.starts_with(QUESTION_MARK) {
        UniqueArc::new(ResourceData::parse_raw(unresolved_resource.to_owned()))
      } else {
        // resource without scheme and with path
        let resolve_args = ResolveArgs {
          importer: importer.as_ref(),
          issuer: data.issuer.as_deref(),
          context: if !context_scheme.is_none() {
            self.options.context.clone()
          } else {
            data.context.clone()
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

    let effect_indices = if let Some(match_resource_data) = &mut match_resource_data
      && let Some((module, module_type)) = match_ext(match_resource_data.resource())
    {
      match_module_type = Some(module_type.into());
      *match_resource_data = ResourceData::parse_match_resource(module.to_owned());

      ModuleRuleEffectIndices::new()
    } else {
      //TODO: with contextScheme
      self
        .match_rule_effects(
          if let Some(match_resource_data) = match_resource_data.as_ref() {
            match_resource_data
          } else {
            &resource_data
          },
          data.dependencies[0].as_ref(),
          data.issuer.as_deref(),
          data.issuer_layer.as_deref(),
        )
        .await?
    };
    let module_options = &self.options.module;
    let mut rule_module_type = None;
    let mut resolved_module_layer = data.issuer_layer.as_ref();
    let mut resolved_side_effects = None;
    let mut resolved_extract_source_map = None;
    let mut can_cache_rule_effect = inline_loaders.is_empty();
    for &idx in &effect_indices {
      let effect = &module_options.effects[idx as usize];
      rule_module_type = effect.r#type.or(rule_module_type);
      resolved_module_layer = effect.layer.as_ref().or(resolved_module_layer);
      resolved_side_effects = effect.side_effects.or(resolved_side_effects);
      resolved_extract_source_map = effect.extract_source_map.or(resolved_extract_source_map);
      if can_cache_rule_effect {
        match &effect.r#use {
          ModuleRuleUse::Array(array_use) => {
            if array_use.iter().any(|loader| {
              loader.ident.is_none() && extract_loader_reference_ident(&loader.loader).is_some()
            }) {
              can_cache_rule_effect = false;
            }
          }
          ModuleRuleUse::Func(_) => {
            can_cache_rule_effect = false;
          }
        }
      }
    }
    // Like webpack, `!!` also disables Rule.type, but preserves an explicit matchResource type.
    let resolved_module_type = if no_pre_post_auto_loaders {
      match_module_type
    } else {
      rule_module_type.or(match_module_type)
    }
    .unwrap_or(ModuleType::JsAuto);
    let resolved_module_layer = resolved_module_layer.cloned();

    let resource = resource_data.resource();
    let (user_request, request, resolved_effect) = if can_cache_rule_effect {
      let user_request = if let Some(match_resource_data) = &match_resource_data {
        concat_string!(match_resource_data.resource(), "!=!", resource)
      } else {
        resource.to_owned()
      };
      let cache_key = RuleEffectCacheKey {
        effect_indices,
        module_type: resolved_module_type,
        no_auto_loaders,
        no_pre_auto_loaders,
        no_pre_post_auto_loaders,
      };
      if let Some(cached) = self
        .rule_effect_cache
        .get(&cache_key)
        .map(|entry| Arc::clone(entry.value()))
      {
        if !cached.file_dependencies.is_empty() {
          data
            .file_dependencies
            .extend(cached.file_dependencies.iter().cloned());
        }
        if !cached.missing_dependencies.is_empty() {
          data
            .missing_dependencies
            .extend(cached.missing_dependencies.iter().cloned());
        }
        let request = format_request_with_prefix(&cached.request_prefix, resource);
        (user_request, request, Arc::clone(&cached.effect))
      } else {
        let prev_file_deps = std::mem::take(&mut data.file_dependencies);
        let prev_missing_deps = std::mem::take(&mut data.missing_dependencies);
        let resolve_result = resolve_rule_loaders(
          plugin_driver,
          &self.options.context,
          loader_resolver,
          module_options,
          &cache_key.effect_indices,
          no_auto_loaders,
          no_pre_auto_loaders,
          no_pre_post_auto_loaders,
          data,
        )
        .await;
        let loader_file_deps = std::mem::replace(&mut data.file_dependencies, prev_file_deps);
        let loader_missing_deps =
          std::mem::replace(&mut data.missing_dependencies, prev_missing_deps);
        let resolved_loaders = match resolve_result {
          Ok(loaders) => loaders,
          Err(err) => {
            merge_resolve_dependencies(&mut data.file_dependencies, loader_file_deps);
            merge_resolve_dependencies(&mut data.missing_dependencies, loader_missing_deps);
            return Err(err);
          }
        };
        let cached_file_deps: Box<[InternedPath]> = loader_file_deps.iter().cloned().collect();
        let cached_missing_deps: Box<[InternedPath]> =
          loader_missing_deps.iter().cloned().collect();
        merge_resolve_dependencies(&mut data.file_dependencies, loader_file_deps);
        merge_resolve_dependencies(&mut data.missing_dependencies, loader_missing_deps);

        let request_prefix = build_loader_request_prefix(&resolved_loaders);
        let (loaders, loader_metadata) = split_resolved_loaders(resolved_loaders);
        let rule_options =
          module_options.get_rule_options(&cache_key.effect_indices, resolved_module_type);
        let cached = self
          .rule_effect_cache
          .entry(cache_key)
          .or_insert_with(|| {
            Arc::new(CachedRuleEffect {
              effect: Arc::new(ResolvedModuleEffect {
                rule_options,
                loaders,
                loader_metadata,
                extract_source_map: resolved_extract_source_map,
              }),
              request_prefix,
              file_dependencies: cached_file_deps,
              missing_dependencies: cached_missing_deps,
            })
          })
          .value()
          .clone();
        let request = format_request_with_prefix(&cached.request_prefix, resource);
        (user_request, request, Arc::clone(&cached.effect))
      }
    } else {
      let mut resolved_inline_loaders = Vec::with_capacity(inline_loaders.len());
      for r in inline_loaders {
        let l = resolve_inline_loader(r, module_options);
        resolved_inline_loaders.push(
          resolve_each_with_resolved_metadata(plugin_driver, &context, loader_resolver, &l, data)
            .await?,
        );
      }

      let user_request = {
        let suffix = stringify_resolved_loaders_and_resource(&resolved_inline_loaders, resource);
        if let Some(match_resource_data) = &match_resource_data {
          let mut resource = match_resource_data.resource().to_owned();
          resource += "!=!";
          resource += &*suffix;
          resource
        } else {
          suffix.into_owned()
        }
      };

      let resolved_loaders: Vec<ResolvedLoader> = {
        let mut pre_loaders: SmallVec<[Cow<'_, [ModuleRuleUseLoader]>; 2]> = SmallVec::new();
        let mut post_loaders: SmallVec<[Cow<'_, [ModuleRuleUseLoader]>; 2]> = SmallVec::new();
        let mut normal_loaders: SmallVec<[Cow<'_, [ModuleRuleUseLoader]>; 2]> = SmallVec::new();
        let mut pre_len = 0usize;
        let mut post_len = 0usize;
        let mut normal_len = 0usize;

        for &idx in &effect_indices {
          let effect = &module_options.effects[idx as usize];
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
                resource: resource_data_for_rules.path().map(|x| x.to_string()),
                resource_query: resource_data_for_rules.query().map(|q| q.to_owned()),
                resource_fragment: resource_data_for_rules.fragment().map(|f| f.to_owned()),
                real_resource: resource_data.path().map(|p| p.to_string()),
                issuer: data.issuer.clone(),
                issuer_layer: data.issuer_layer.clone(),
              };
              let uses = func_use(context).await?;
              for loader in &uses {
                module_options.record_dynamic_loader_reference(loader);
              }
              Cow::Owned(uses)
            }
          };

          match effect.enforce {
            ModuleRuleEnforce::Pre => {
              if !no_pre_auto_loaders && !no_pre_post_auto_loaders {
                pre_len += rule_use.len();
                pre_loaders.push(rule_use);
              }
            }
            ModuleRuleEnforce::Normal => {
              if !no_auto_loaders && !no_pre_auto_loaders {
                normal_len += rule_use.len();
                normal_loaders.push(rule_use);
              }
            }
            ModuleRuleEnforce::Post => {
              if !no_pre_post_auto_loaders {
                post_len += rule_use.len();
                post_loaders.push(rule_use);
              }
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
          all_loaders.append(&mut resolved_inline_loaders);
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

      let request = match resolved_loaders.as_slice() {
        [] => resource.to_owned(),
        [loader] => [loader.loader.request().as_ref(), "!", resource].concat(),
        [first, second] => concat_string!(
          first.loader.request(),
          "!",
          second.loader.request(),
          "!",
          resource
        ),
        loaders => loaders
          .iter()
          .map(|i| i.loader.request())
          .chain(std::iter::once(Cow::Borrowed(resource)))
          .collect::<Vec<_>>()
          .join("!"),
      };
      let (loaders, loader_metadata) = split_resolved_loaders(resolved_loaders);
      let rule_options = module_options.get_rule_options(&effect_indices, resolved_module_type);
      let effect = Arc::new(ResolvedModuleEffect {
        rule_options,
        loaders,
        loader_metadata,
        extract_source_map: resolved_extract_source_map,
      });
      (user_request, request, effect)
    };

    let rule_options = &resolved_effect.rule_options;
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
      effect: resolved_effect,
    };
    if let Some(false) = hooks.after_resolve.call(data, &mut create_data).await? {
      return Ok(Some(ModuleFactoryResult::default()));
    }

    let created_module = hooks.create_module.call(data, &mut create_data).await?;
    // Keep the resource unique until the hooks that update it have finished.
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
  if resolved.is_empty() {
    return;
  }
  // Hooks may have added dependencies before resolution.
  if target.is_empty() {
    *target = resolved;
  } else {
    target.extend(resolved);
  }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_rule_loaders(
  plugin_driver: &SharedPluginDriver,
  context: &Context,
  loader_resolver: &Resolver,
  module_options: &ModuleOptions,
  effect_indices: &ModuleRuleEffectIndices,
  no_auto_loaders: bool,
  no_pre_auto_loaders: bool,
  no_pre_post_auto_loaders: bool,
  data: &mut ModuleFactoryCreateData,
) -> Result<Vec<ResolvedLoader>> {
  let mut pre_loaders: SmallVec<[&[ModuleRuleUseLoader]; 2]> = SmallVec::new();
  let mut post_loaders: SmallVec<[&[ModuleRuleUseLoader]; 2]> = SmallVec::new();
  let mut normal_loaders: SmallVec<[&[ModuleRuleUseLoader]; 2]> = SmallVec::new();
  let mut pre_len = 0usize;
  let mut post_len = 0usize;
  let mut normal_len = 0usize;

  for &idx in effect_indices {
    let effect = &module_options.effects[idx as usize];
    let ModuleRuleUse::Array(array_use) = &effect.r#use else {
      unreachable!("dynamic rule uses bypass rule_effect_cache");
    };
    if array_use.is_empty() {
      continue;
    }
    let rule_use = array_use.as_slice();
    match effect.enforce {
      ModuleRuleEnforce::Pre => {
        if !no_pre_auto_loaders && !no_pre_post_auto_loaders {
          pre_len += rule_use.len();
          pre_loaders.push(rule_use);
        }
      }
      ModuleRuleEnforce::Normal => {
        if !no_auto_loaders && !no_pre_auto_loaders {
          normal_len += rule_use.len();
          normal_loaders.push(rule_use);
        }
      }
      ModuleRuleEnforce::Post => {
        if !no_pre_post_auto_loaders {
          post_len += rule_use.len();
          post_loaders.push(rule_use);
        }
      }
    }
  }

  let mut all_loaders = Vec::with_capacity(pre_len + post_len + normal_len);
  for l in post_loaders
    .iter()
    .chain(normal_loaders.iter())
    .chain(pre_loaders.iter())
    .flat_map(|loaders| loaders.iter())
  {
    all_loaders.push(
      resolve_each_with_metadata(
        plugin_driver,
        context,
        loader_resolver,
        l,
        module_options,
        data,
      )
      .await?,
    );
  }
  Ok(all_loaders)
}

fn build_loader_request_prefix(loaders: &[ResolvedLoader]) -> Box<str> {
  if loaders.is_empty() {
    return Box::from("");
  }
  let requests: SmallVec<[Cow<'_, str>; 4]> = loaders
    .iter()
    .map(|resolved| resolved.loader.request())
    .collect();
  let total_len: usize = requests.iter().map(|req| req.len() + 1).sum();
  let mut prefix = String::with_capacity(total_len);
  for req in requests {
    prefix.push_str(&req);
    prefix.push('!');
  }
  prefix.into_boxed_str()
}

fn format_request_with_prefix(prefix: &str, resource: &str) -> String {
  if prefix.is_empty() {
    resource.to_owned()
  } else {
    concat_string!(prefix, resource)
  }
}

fn split_resolved_loaders(
  resolved_loaders: Vec<ResolvedLoader>,
) -> (Box<[BoxLoader]>, Option<LoaderMetadataList>) {
  let has_metadata = resolved_loaders
    .iter()
    .any(|resolved| resolved.metadata.is_some());
  let loader_metadata = has_metadata.then(|| {
    resolved_loaders
      .iter()
      .map(|resolved| resolved.metadata.clone())
      .collect()
  });
  let loaders = resolved_loaders
    .into_iter()
    .map(|resolved| resolved.loader)
    .collect();
  (loaders, loader_metadata)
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

fn stringify_resolved_loaders_and_resource<'a>(
  loaders: &[ResolvedLoader],
  resource: &'a str,
) -> Cow<'a, str> {
  if !loaders.is_empty() {
    let mut s = String::new();
    for resolved in loaders {
      let request = resolved.loader.request();
      if let Some((_type, ident)) = request.split_once('|') {
        s.push_str(ident);
      } else {
        s.push_str(&request);
      }
      s.push('!');
    }
    s.push_str(resource);
    Cow::Owned(s)
  } else {
    Cow::Borrowed(resource)
  }
}

fn extract_loader_reference_ident(loader_request: &str) -> Option<Cow<'_, str>> {
  let (_, query, _) = split_resource(loader_request);
  let ident = query?.strip_prefix("??")?;
  if ident.is_empty() {
    return None;
  }
  let ident = strip_zero_width_space_for_fragment(ident);
  (!ident.is_empty()).then_some(ident)
}

fn resolve_inline_loader<'a>(
  loader_request: &str,
  module_options: &'a ModuleOptions,
) -> Cow<'a, ModuleRuleUseLoader> {
  let reference = extract_loader_reference_ident(loader_request)
    .and_then(|ident| module_options.get_loader_reference(ident.as_ref()));
  if let Some(reference) = reference {
    if reference.loader == loader_request {
      return reference;
    }
    return Cow::Owned(ModuleRuleUseLoader::new(
      loader_request.to_owned(),
      reference.options.clone(),
      reference.metadata.clone(),
    ));
  }
  Cow::Owned(ModuleRuleUseLoader::new(
    loader_request.to_owned(),
    None,
    None,
  ))
}

fn resolve_loader_reference<'a>(
  loader: &'a ModuleRuleUseLoader,
  module_options: &'a ModuleOptions,
) -> Cow<'a, ModuleRuleUseLoader> {
  if loader.ident.is_some() {
    return Cow::Borrowed(loader);
  }
  let Some(ident) = extract_loader_reference_ident(&loader.loader) else {
    return Cow::Borrowed(loader);
  };
  let Some(reference) = module_options.get_loader_reference(ident.as_ref()) else {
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
  pub raw_request: String,
  pub request: String,
  pub user_request: String,
  pub module_type: ModuleType,
  pub layer: Option<ModuleLayer>,
  pub import_phase: ImportPhase,
  pub(crate) resource_resolve_data: Arc<ResourceData>,
  pub match_resource: Option<Box<ResourceData>>,
  pub context: Option<Context>,
  pub parser_and_generator: Box<dyn ParserAndGenerator>,
  pub effect: Arc<ResolvedModuleEffect>,
  pub side_effects: Option<bool>,
}

impl NormalModuleCreateData {
  pub fn resource_resolve_data(&self) -> &ResourceData {
    &self.resource_resolve_data
  }

  pub fn update_resource_data(&mut self, new_resource: String) {
    let resource_data = Arc::get_mut(&mut self.resource_resolve_data)
      .expect("shared resource resolve data cannot be mutated after module creation");
    if resource_data.resource() != new_resource {
      let parsed = parse_resource(&new_resource);
      resource_data.update(
        new_resource,
        Some(parsed.path.into_string()),
        parsed.query,
        parsed.fragment,
      );
    }
  }
}

fn split_loader_request(mut input: &str) -> (Vec<&str>, &str) {
  let mut loaders = Vec::new();
  while let Some(end) = memchr(b'!', input.as_bytes()) {
    loaders.push(&input[..end]);
    // Consecutive separators form one split point.
    let rest = &input[end + 1..];
    let skip = rest
      .as_bytes()
      .iter()
      .take_while(|&&byte| byte == b'!')
      .count();
    input = &rest[skip..];
  }
  (loaders, input)
}

fn match_resource(input: &str) -> Option<(&str, &str)> {
  let end = memchr(b'!', input.as_bytes())?;
  if end == 0 {
    return None;
  }
  let rest = input[end..].strip_prefix("!=!")?;
  Some((&input[..end], &input[..input.len() - rest.len()]))
}

fn match_ext(input: &str) -> Option<(&str, &str)> {
  static MARKERS: LazyLock<[memmem::Finder<'static>; 2]> = LazyLock::new(|| {
    [
      memmem::Finder::new(b".rspack["),
      memmem::Finder::new(b".webpack["),
    ]
  });

  let input = input.strip_suffix(']')?;
  let bytes = input.as_bytes();
  // A suffix can only start after the previous closing bracket.
  let suffix_start = memrchr(b']', bytes).map_or(0, |index| index + 1);
  for marker in MARKERS.iter() {
    if let Some(start) = marker.find(&bytes[suffix_start..]) {
      let start = suffix_start + start;
      let module_type = &input[start + marker.needle().len()..];
      if !module_type.is_empty() {
        return Some((&input[..start], module_type));
      }
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn test_split_loader_request() {
    assert_eq!(split_loader_request("./index.js"), (vec![], "./index.js"));
    assert_eq!(split_loader_request("a!b"), (vec!["a"], "b"));
    assert_eq!(split_loader_request("a!!b"), (vec!["a"], "b"));
    assert_eq!(split_loader_request("!!a!!a!!"), (vec!["", "a", "a"], ""));
  }

  #[test]
  fn test_match_ext() {
    assert!(match_ext("foo.webpack[type/javascript]").is_some());
    let cap = match_ext("foo.webpack[type/javascript]").unwrap();

    assert_eq!(cap, ("foo", "type/javascript"));

    assert_eq!(
      match_ext("foo.css.webpack[javascript/auto]"),
      Some(("foo.css", "javascript/auto"))
    );

    // Test .rspack support
    assert!(match_ext("foo.rspack[type/javascript]").is_some());
    let cap = match_ext("foo.rspack[type/javascript]").unwrap();

    assert_eq!(cap, ("foo", "type/javascript"));

    assert_eq!(
      match_ext("foo.css.rspack[javascript/auto]"),
      Some(("foo.css", "javascript/auto"))
    );
  }
}
