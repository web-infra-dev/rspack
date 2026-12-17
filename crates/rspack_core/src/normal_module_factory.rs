use std::{
  borrow::Cow,
  sync::{Arc, LazyLock, OnceLock, UniqueArc},
};

use dashmap::mapref::entry::Entry;
use memchr::{memchr, memmem, memrchr};
use rspack_collections::IdentifierDashMap;
use rspack_error::{Result, error};
use rspack_hook::define_hook;
use rspack_loader_runner::{
  Loader, LoaderMetadata, LoaderMetadataList, Scheme, get_scheme, parse_resource,
};
use rspack_paths::Utf8PathExt;
use rspack_util::{
  fx_hash::FxDashMap,
  identifier::{split_resource, strip_zero_width_space_for_fragment},
};
use smallvec::SmallVec;

use crate::{
  BoxLoader, BoxModule, CompilerOptions, Context, Dependency, DependencyCategory, DependencyType,
  FactoryMeta, FuncUseCtx, GeneratorOptions, ImportPhase, MatchContext, ModuleExt, ModuleFactory,
  ModuleFactoryCreateData, ModuleFactoryResult, ModuleIdentifier, ModuleOptions,
  ModuleRuleEffectIndices, ModuleRuleEnforce, ModuleRuleUse, ModuleRuleUseLoader, ModuleType,
  NormalModule, ParserAndGenerator, ParserOptions, RawModule, ResolveArgs, ResolveDependencies,
  ResolveOptionsWithDependencyType, ResolveResult, Resolver, ResolverFactory, ResourceData,
  RunnerContext, RuntimeGlobals, SharedPluginDriver, diagnostics::EmptyDependency, resolve,
  utils::match_module_rules,
};

define_hook!(NormalModuleFactoryBeforeResolve: SeriesBail(data: &mut ModuleFactoryCreateData) -> bool,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryFactorize: SeriesBail(data: &mut ModuleFactoryCreateData) -> BoxModule,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryResolve: SeriesBail(data: &mut ModuleFactoryCreateData) -> NormalModuleFactoryResolveResult,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryResolveForScheme: SeriesBail(data: &mut ModuleFactoryCreateData, resource_data: &mut ResourceData, for_name: &Scheme) -> bool,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryResolveInScheme: SeriesBail(data: &mut ModuleFactoryCreateData, resource_data: &mut ResourceData, for_name: &Scheme) -> bool,tracing=false);
define_hook!(NormalModuleFactoryAfterResolve: SeriesBail(data: &mut ModuleFactoryCreateData, create_data: &mut NormalModuleCreateData) -> bool,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryCreateModule: SeriesBail(data: &mut ModuleFactoryCreateData, create_data: &mut NormalModuleCreateData) -> BoxModule,tracing=false, intercept = true);
define_hook!(NormalModuleFactoryModule: Series(data: &mut ModuleFactoryCreateData, create_data: &NormalModuleCreateData, module: &mut BoxModule),tracing=false);
define_hook!(NormalModuleFactoryParser: Series(module_type: &ModuleType, parser: &mut Box<dyn ParserAndGenerator>, parser_options: Option<&ParserOptions>),tracing=false);
define_hook!(NormalModuleFactoryResolveLoader: SeriesBail(context: &Context, resolver: &Resolver, l: &ModuleRuleUseLoader, data: &mut ModuleFactoryCreateData) -> BoxLoader,tracing=false);
define_hook!(NormalModuleFactoryAfterFactorize: Series(data: &mut ModuleFactoryCreateData, module: &mut BoxModule),tracing=false);

pub enum NormalModuleFactoryResolveResult {
  Module(BoxModule),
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
  pub module: NormalModuleFactoryModuleHook,
  pub parser: NormalModuleFactoryParserHook,
  /// Webpack resolves loaders in `NormalModuleFactory`,
  /// Rspack resolves it when normalizing configuration.
  /// So this hook is used to resolve inline loader (inline loader requests).
  // should move to ResolverFactory?
  pub resolve_loader: NormalModuleFactoryResolveLoaderHook,
  pub after_factorize: NormalModuleFactoryAfterFactorizeHook,
  reusable_module_taps: Vec<fn(&NormalModuleCreateData) -> bool>,
}

impl NormalModuleFactoryHooks {
  /// Opt in only for taps that leave the module identifier and dependency
  /// tracking unchanged when the graph already owns the target. A tap
  /// that could mark the module side-effect-free must decline reuse.
  pub fn tap_reusable_module(
    &mut self,
    tap: impl NormalModuleFactoryModule + Send + Sync + 'static,
    can_skip: fn(&NormalModuleCreateData) -> bool,
  ) {
    self.module.tap(tap);
    self.reusable_module_taps.push(can_skip);
  }

  fn can_reuse(&self, data: &NormalModuleCreateData) -> bool {
    self.after_factorize.is_empty()
      && self.module.tap_stages().len() == self.reusable_module_taps.len()
      && self.reusable_module_taps.iter().all(|check| check(data))
  }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct RequestKey(Context, String, DependencyCategory, ImportPhase);

#[derive(Debug)]
struct ResolvedRequest {
  resource: Arc<ResourceData>,
  dependencies: ResolveDependencies,
  effects: ModuleRuleEffectIndices,
}

impl ResolvedRequest {
  fn record_dependencies(&self, data: &mut ModuleFactoryCreateData) {
    // Keep any extra dependencies already supplied by factory hooks.
    for (target, files) in [
      (
        &mut data.file_dependencies,
        &self.dependencies.file_dependencies,
      ),
      (
        &mut data.missing_dependencies,
        &self.dependencies.missing_dependencies,
      ),
    ] {
      if target.is_empty() {
        target.clone_from(files);
      } else {
        target.extend(files.iter().cloned());
      }
    }
  }
}

/// Scoped to one fresh graph. Only share the pure part of resolution.
/// Each issuer still runs the factory hooks and tracks its own dependencies.
#[derive(Debug, Default)]
pub(crate) struct ModuleRegistry {
  issuers: IdentifierDashMap<Option<ModuleIdentifier>>,
  requests: FxDashMap<RequestKey, Arc<ResolvedRequest>>,
  resolved: [OnceLock<ModuleIdentifier>; 32],
}

pub(crate) enum ModuleClaim {
  New,
  Claimed(Option<ModuleIdentifier>),
  Resolved,
}

impl ModuleRegistry {
  pub(crate) fn claim(
    &self,
    id: ModuleIdentifier,
    issuer: Option<ModuleIdentifier>,
  ) -> ModuleClaim {
    if self.is_resolved(id) {
      return ModuleClaim::Resolved;
    }
    match self.issuers.entry(id) {
      // Another edge can reach the writer before the one that won the build.
      Entry::Occupied(entry) => ModuleClaim::Claimed(*entry.get()),
      Entry::Vacant(entry) => {
        entry.insert(issuer);
        ModuleClaim::New
      }
    }
  }

  fn slot(&self, id: ModuleIdentifier) -> &OnceLock<ModuleIdentifier> {
    &self.resolved[id.precomputed_hash() as usize % self.resolved.len()]
  }

  pub(crate) fn remember_resolved(&self, id: ModuleIdentifier) {
    self.slot(id).get_or_init(|| id);
  }

  fn is_resolved(&self, id: ModuleIdentifier) -> bool {
    self.slot(id).get() == Some(&id)
  }
}

#[derive(Debug)]
pub struct NormalModuleFactory {
  options: Arc<CompilerOptions>,
  loader_resolver_factory: Arc<ResolverFactory>,
  plugin_driver: SharedPluginDriver,
}

pub(crate) enum Factorized {
  Created(Option<BoxModule>),
  Resolved(ModuleIdentifier),
  Claimed(ModuleIdentifier, Option<ModuleIdentifier>),
}

#[async_trait::async_trait]
impl ModuleFactory for NormalModuleFactory {
  fn as_normal_module_factory(&self) -> Option<&Self> {
    Some(self)
  }

  async fn create(&self, data: &mut ModuleFactoryCreateData) -> Result<ModuleFactoryResult> {
    let Factorized::Created(module) = self.create_with_reuse(data, None).await? else {
      unreachable!("only graph factorization can reuse a module");
    };
    Ok(ModuleFactoryResult { module })
  }
}

impl NormalModuleFactory {
  pub(crate) async fn create_with_reuse(
    &self,
    data: &mut ModuleFactoryCreateData,
    reuse: Option<&ModuleRegistry>,
  ) -> Result<Factorized> {
    if let Some(before_resolve_data) = self.before_resolve(data).await? {
      return Ok(Factorized::Created(before_resolve_data.module));
    }
    let mut factory_result = self.factorize(data, reuse).await?;

    if let Factorized::Created(Some(module)) = &mut factory_result {
      self
        .plugin_driver
        .normal_module_factory_hooks
        .after_factorize
        .call(data, module)
        .await?;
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
    Self {
      options,
      loader_resolver_factory,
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

  fn get_loader_resolver(&self) -> Arc<Resolver> {
    self
      .loader_resolver_factory
      .get(ResolveOptionsWithDependencyType {
        resolve_options: None,
        resolve_to_context: false,
        dependency_category: DependencyCategory::CommonJS,
      })
  }

  async fn resolve_normal_module(
    &self,
    data: &mut ModuleFactoryCreateData,
    reuse: Option<&ModuleRegistry>,
  ) -> Result<Factorized> {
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
    let loader_resolver = std::cell::LazyCell::new(|| self.get_loader_resolver());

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

    // Use the request after beforeResolve/factorize/resolve hooks. A package
    // may resolve differently in each directory. Avoid indexing one-off
    // relative paths, custom resolvers, schemes and inline loader requests.
    let reuse_key = (reuse.is_some()
      && data.resolve_options.is_none()
      && scheme.is_none()
      && context_scheme.is_none()
      && !raw_request.starts_with(['.', '?'])
      && !raw_request.contains('!')
      && dependency.get_attributes().is_none())
    .then(|| {
      RequestKey(
        context.clone(),
        raw_request.clone(),
        dependency_category,
        dependency_phase,
      )
    });
    let cached = reuse_key
      .as_ref()
      .and_then(|key| reuse?.requests.get(key).map(|entry| entry.value().clone()));
    let mut pending_request = None;
    let resource_data = if let Some(cached) = &cached {
      cached.record_dependencies(data);
      cached.resource.clone()
    } else if !scheme.is_none() {
      // resource with scheme
      let mut resource_data =
        UniqueArc::new(ResourceData::parse_raw(unresolved_resource.to_owned()));
      plugin_driver
        .normal_module_factory_hooks
        .resolve_for_scheme
        .call(data, &mut resource_data, &scheme)
        .await?;
      UniqueArc::into_arc(resource_data)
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
        handled.then(|| UniqueArc::into_arc(resource_data))
      }
    {
      resource_data
    } else {
      // resource without scheme and without path
      if unresolved_resource.is_empty() || unresolved_resource.starts_with(QUESTION_MARK) {
        Arc::new(ResourceData::parse_raw(unresolved_resource.to_owned()))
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
        pending_request = reuse_key.map(|key| (key, resolve_dependencies.clone()));
        data
          .file_dependencies
          .extend(resolve_dependencies.file_dependencies);
        data
          .missing_dependencies
          .extend(resolve_dependencies.missing_dependencies);

        match resource_data {
          Ok(ResolveResult::Resource(resource)) => Arc::new(resource.into()),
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

            return Ok(Factorized::Created(Some(raw_module)));
          }
          Err(err) => return Err(err),
        }
      }
    };

    let effect_indices = if let Some(cached) = cached {
      cached.effects.clone()
    } else if let Some(match_resource_data) = &mut match_resource_data
      && let Some((module, module_type)) = match_ext(match_resource_data.resource())
    {
      match_module_type = Some(module_type.into());
      *match_resource_data = ResourceData::parse_match_resource(module.to_owned());

      ModuleRuleEffectIndices::new()
    } else {
      let (effects, reusable) = self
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
        .await?;
      if reusable
        && let Some((key, dependencies)) = pending_request
        && let Some(reuse) = reuse
      {
        reuse.requests.insert(
          key,
          Arc::new(ResolvedRequest {
            resource: resource_data.clone(),
            dependencies,
            effects: effects.clone(),
          }),
        );
      }
      effects
    };
    let module_options = &self.options.module;
    let mut resolved_inline_loaders = Vec::with_capacity(inline_loaders.len());
    for r in inline_loaders {
      let l = resolve_inline_loader(r, module_options);
      resolved_inline_loaders.push(
        resolve_each_with_resolved_metadata(plugin_driver, &context, &loader_resolver, &l, data)
          .await?,
      );
    }

    let user_request = {
      let suffix =
        stringify_resolved_loaders_and_resource(&resolved_inline_loaders, resource_data.resource());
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
            &loader_resolver,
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
            &loader_resolver,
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
            &loader_resolver,
            l,
            module_options,
            data,
          )
          .await?,
        )
      }

      all_loaders
    };

    let resource = resource_data.resource();
    let request = match resolved_loaders.as_slice() {
      [] => resource.to_owned(),
      [loader] => [loader.loader.request().as_ref(), "!", resource].concat(),
      loaders => {
        let s = loaders
          .iter()
          .map(|i| i.loader.request())
          .collect::<Vec<_>>()
          .join("!");
        format!("{s}!{resource}")
      }
    };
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
    let resolved_module_type = if no_pre_post_auto_loaders {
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
    let mut resolved_parser_and_generator = self
      .plugin_driver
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
    self
      .plugin_driver
      .normal_module_factory_hooks
      .parser
      .call(
        &resolved_module_type,
        &mut resolved_parser_and_generator,
        rule_options.parser.as_deref(),
      )
      .await?;

    let mut create_data = {
      let mut create_data = NormalModuleCreateData {
        raw_request,
        request,
        user_request,
        match_resource: match_resource_data
          .as_ref()
          .map(|d| d.resource().to_owned()),
        side_effects: resolved_side_effects,
        context: resource_data.context().map(str::to_owned),
        parser_options: rule_options.parser.clone(),
        generator_options: rule_options.generator.clone(),
        resource_resolve_data: resource_data,
      };
      if let Some(plugin_result) = self
        .plugin_driver
        .normal_module_factory_hooks
        .after_resolve
        .call(data, &mut create_data)
        .await?
        && !plugin_result
      {
        // ignored
        // See https://github.com/webpack/webpack/blob/6be4065ade1e252c1d8dcba4af0f43e32af1bdc1/lib/NormalModuleFactory.js#L301
        return Ok(Factorized::Created(None));
      }

      create_data
    };

    let mut module = if let Some(module) = self
      .plugin_driver
      .normal_module_factory_hooks
      .create_module
      .call(data, &mut create_data)
      .await?
    {
      module
    } else {
      // Both request and resource can be rewritten by the preceding hooks.
      // Use exactly the id NormalModule would construct from their result.
      if let Some(reuse) = reuse
        && !create_data.raw_request.starts_with('.')
        && plugin_driver
          .normal_module_factory_hooks
          .can_reuse(&create_data)
      {
        let id = ModuleIdentifier::from(
          NormalModule::create_id(
            &resolved_module_type,
            resolved_module_layer.as_ref(),
            &create_data.request,
            dependency_phase,
          )
          .as_ref(),
        );
        if reuse.is_resolved(id) {
          return Ok(Factorized::Resolved(id));
        }
        // A worker already owns the build, but the writer may still need
        // this edge for lazy re-exports. Preserve the first issuer.
        if let Some(issuer) = reuse.issuers.get(&id) {
          return Ok(Factorized::Claimed(id, *issuer));
        }
      }
      NormalModule::new(
        create_data.request.clone(),
        create_data.user_request.clone(),
        create_data.raw_request.clone(),
        resolved_module_type,
        resolved_module_layer,
        resolved_parser_and_generator,
        effect_indices,
        match_resource_data,
        Arc::clone(&create_data.resource_resolve_data),
        loaders,
        loader_metadata,
        create_data.context.clone().map(|x| x.into()),
        resolved_extract_source_map,
        dependency_phase,
      )
      .boxed()
    };

    self
      .plugin_driver
      .normal_module_factory_hooks
      .module
      .call(data, &create_data, &mut module)
      .await?;

    Ok(Factorized::Created(Some(module)))
  }

  async fn match_rule_effects(
    &self,
    resource_data: &ResourceData,
    dependency: &dyn Dependency,
    issuer: Option<&str>,
    issuer_layer: Option<&str>,
  ) -> Result<(ModuleRuleEffectIndices, bool)> {
    let mut effect_indices = ModuleRuleEffectIndices::new();
    let match_ctx = MatchContext {
      resource_data,
      issuer,
      issuer_layer,
      dependency: *dependency.category(),
      phase: dependency.get_phase(),
      attributes: dependency.get_attributes(),
    };
    let reusable =
      match_module_rules(&self.options.module.rules, &match_ctx, &mut effect_indices).await?;
    Ok((effect_indices, reusable))
  }

  async fn factorize(
    &self,
    data: &mut ModuleFactoryCreateData,
    reuse: Option<&ModuleRegistry>,
  ) -> Result<Factorized> {
    if let Some(result) = self
      .plugin_driver
      .normal_module_factory_hooks
      .factorize
      .call(data)
      .await?
    {
      return Ok(Factorized::Created(Some(result)));
    }

    if let Some(result) = self
      .plugin_driver
      .normal_module_factory_hooks
      .resolve
      .call(data)
      .await?
    {
      let NormalModuleFactoryResolveResult::Module(result) = result;
      return Ok(Factorized::Created(Some(result)));
    }

    self.resolve_normal_module(data, reuse).await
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
  pub parser_options: Option<Arc<ParserOptions>>,
  pub generator_options: Option<Arc<GeneratorOptions>>,
  pub raw_request: String,
  pub request: String,
  pub user_request: String,
  resource_resolve_data: Arc<ResourceData>,
  pub match_resource: Option<String>,
  pub side_effects: Option<bool>,
  pub context: Option<String>,
}

impl NormalModuleCreateData {
  pub fn resource_resolve_data(&self) -> &ResourceData {
    &self.resource_resolve_data
  }

  pub fn update_resource_data(&mut self, new_resource: String) {
    if self.resource_resolve_data.resource() != new_resource {
      // A cached resource is shared with other issuers until a hook rewrites it.
      let resource_data = Arc::make_mut(&mut self.resource_resolve_data);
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
