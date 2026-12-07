use async_recursion::async_recursion;
use rspack_error::Result;
use rspack_loader_runner::{DescriptionData, ResourceData, Scheme, get_scheme};
use rspack_paths::Utf8Path;

use crate::{
  DataRef, DependencyCategory, Filename, ImportAttributes, ImportPhase, ModuleRule,
  ModuleRuleEffectIndices, PlaceholderKind, RuleSetConditionWithEmpty,
};

pub struct MatchContext<'ctx> {
  pub resource_data: &'ctx ResourceData,
  pub issuer: Option<&'ctx str>,
  pub issuer_layer: Option<&'ctx str>,
  pub dependency: DependencyCategory,
  pub phase: ImportPhase,
  pub attributes: Option<&'ctx ImportAttributes>,
}

#[derive(Clone)]
struct RuleAsResource {
  path: String,
  resource: String,
}

#[derive(Clone)]
struct MatchResourceData<'ctx> {
  base: &'ctx ResourceData,
  as_override: Option<RuleAsResource>,
}

impl<'ctx> MatchResourceData<'ctx> {
  fn new(base: &'ctx ResourceData) -> Self {
    Self {
      base,
      as_override: None,
    }
  }

  fn resource(&self) -> &str {
    self
      .as_override
      .as_ref()
      .map_or_else(|| self.base.resource(), |r| &r.resource)
  }

  fn path(&self) -> Option<&Utf8Path> {
    self
      .as_override
      .as_ref()
      .map_or_else(|| self.base.path(), |r| Some(Utf8Path::new(&r.path)))
  }

  fn query(&self) -> Option<&str> {
    self.base.query()
  }

  fn fragment(&self) -> Option<&str> {
    self.base.fragment()
  }

  fn mimetype(&self) -> Option<&str> {
    self.base.mimetype()
  }

  fn description(&self) -> Option<&DescriptionData> {
    self.base.description()
  }

  fn get_scheme(&self) -> Scheme {
    self
      .as_override
      .as_ref()
      .map_or_else(|| self.base.get_scheme(), |r| get_scheme(&r.path))
  }

  fn apply_rule_as(&mut self, template: &Filename) {
    let Some(resource_path) = self.path().map(Utf8Path::as_str) else {
      return;
    };
    let Some(compiled) = template.compiled_template() else {
      return;
    };
    let path = compiled.render_with(|placeholder| match placeholder.kind() {
      PlaceholderKind::ResourcePath => Some(resource_path.into()),
      _ => None,
    });
    let mut resource = path.clone();
    if let Some(query) = self.query() {
      resource.push_str(query);
    }
    if let Some(fragment) = self.fragment() {
      resource.push_str(fragment);
    }
    self.as_override = Some(RuleAsResource { path, resource });
  }

  fn as_data_ref(&self) -> DataRef<'_> {
    match &self.as_override {
      Some(overridden) => DataRef::Resource {
        resource: &overridden.resource,
        path: Some(&overridden.path),
        query: self.query(),
        fragment: self.fragment(),
      },
      None => DataRef::Str(self.base.resource()),
    }
  }
}

pub async fn module_rules_matcher<'ctx>(
  rules: &[ModuleRule],
  ctx: &MatchContext<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Result<()> {
  let matched_rules_len = matched_rules.len();
  let mut resource_data = MatchResourceData::new(ctx.resource_data);
  if let Some(result) = module_rules_matcher_sync(rules, ctx, &mut resource_data, matched_rules) {
    return result;
  }
  matched_rules.truncate(matched_rules_len);
  resource_data = MatchResourceData::new(ctx.resource_data);
  module_rules_matcher_async(rules, ctx, &mut resource_data, matched_rules).await
}

fn module_rules_matcher_sync<'ctx>(
  rules: &[ModuleRule],
  ctx: &MatchContext<'ctx>,
  resource_data: &mut MatchResourceData<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Option<Result<()>> {
  for rule in rules {
    match module_rule_matcher_sync(rule, ctx, resource_data, matched_rules) {
      Some(Ok(_)) => {}
      Some(Err(err)) => return Some(Err(err)),
      None => return None,
    }
  }
  Some(Ok(()))
}

async fn module_rules_matcher_async<'ctx>(
  rules: &[ModuleRule],
  ctx: &MatchContext<'ctx>,
  resource_data: &mut MatchResourceData<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Result<()> {
  for rule in rules {
    module_rule_matcher_async(rule, ctx, resource_data, matched_rules).await?;
  }
  Ok(())
}

macro_rules! ensure_sync_matched {
  ($result:expr) => {
    match $result {
      Some(Ok(true)) => {}
      Some(Ok(false)) => return Some(Ok(false)),
      Some(Err(err)) => return Some(Err(err)),
      None => return None,
    }
  };
}

macro_rules! ensure_sync_not_matched {
  ($result:expr) => {
    match $result {
      Some(Ok(true)) => return Some(Ok(false)),
      Some(Ok(false)) => {}
      Some(Err(err)) => return Some(Err(err)),
      None => return None,
    }
  };
}

fn check_optional_sync(
  condition: &RuleSetConditionWithEmpty,
  data: Option<DataRef<'_>>,
) -> Option<Result<bool>> {
  match data {
    Some(data) => condition.try_match_sync(data),
    None => condition.match_when_empty_sync(),
  }
}

async fn check_optional_async(
  condition: &RuleSetConditionWithEmpty,
  data: Option<DataRef<'_>>,
) -> Result<bool> {
  match data {
    Some(data) => condition.try_match(data).await,
    None => condition.match_when_empty().await,
  }
}

/// Append matched effect indices and report whether the rule matched.
async fn module_rule_matcher<'ctx>(
  module_rule: &ModuleRule,
  ctx: &MatchContext<'ctx>,
  resource_data: &mut MatchResourceData<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Result<bool> {
  let matched_rules_len = matched_rules.len();
  let original_resource_data = resource_data.clone();
  if let Some(result) = module_rule_matcher_sync(module_rule, ctx, resource_data, matched_rules) {
    return result;
  }
  matched_rules.truncate(matched_rules_len);
  *resource_data = original_resource_data;
  module_rule_matcher_async(module_rule, ctx, resource_data, matched_rules).await
}

fn module_rule_matcher_sync<'ctx>(
  module_rule: &ModuleRule,
  ctx: &MatchContext<'ctx>,
  resource_data: &mut MatchResourceData<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Option<Result<bool>> {
  let matcher = &module_rule.matcher;
  if let Some(test_rule) = &matcher.rspack_resource {
    ensure_sync_matched!(test_rule.try_match_sync(resource_data.resource().into()));
  }

  let resource_path = resource_data
    .path()
    .unwrap_or_else(|| Utf8Path::new(""))
    .as_str();

  let test_unmatched = if let Some(test_rule) = &matcher.test {
    match test_rule.try_match_sync(resource_path.into()) {
      Some(Ok(true)) => false,
      Some(Ok(false)) => true,
      Some(Err(err)) => return Some(Err(err)),
      None => return None,
    }
  } else {
    false
  };
  if test_unmatched {
    return Some(Ok(false));
  } else if let Some(resource_rule) = &matcher.resource {
    ensure_sync_matched!(resource_rule.try_match_sync(resource_path.into()));
  }

  if let Some(include_rule) = &matcher.include {
    ensure_sync_matched!(include_rule.try_match_sync(resource_path.into()));
  }

  if let Some(exclude_rule) = &matcher.exclude {
    ensure_sync_not_matched!(exclude_rule.try_match_sync(resource_path.into()));
  }

  if let Some(resource_query_rule) = &matcher.resource_query {
    ensure_sync_matched!(check_optional_sync(
      resource_query_rule,
      resource_data.query().map(Into::into),
    ));
  }

  if let Some(resource_fragment_condition) = &matcher.resource_fragment {
    ensure_sync_matched!(check_optional_sync(
      resource_fragment_condition,
      resource_data.fragment().map(Into::into),
    ));
  }

  if let Some(mimetype_condition) = &matcher.mimetype {
    ensure_sync_matched!(check_optional_sync(
      mimetype_condition,
      resource_data.mimetype().map(Into::into),
    ));
  }

  if let Some(scheme_condition) = &matcher.scheme {
    let scheme = resource_data.get_scheme();
    if scheme.is_none() {
      ensure_sync_matched!(scheme_condition.match_when_empty_sync());
    }
    ensure_sync_matched!(scheme_condition.try_match_sync(scheme.as_str().into()));
  }

  if let Some(issuer_rule) = &matcher.issuer {
    ensure_sync_matched!(check_optional_sync(issuer_rule, ctx.issuer.map(Into::into),));
  }

  if let Some(issuer_layer_rule) = &matcher.issuer_layer {
    ensure_sync_matched!(check_optional_sync(
      issuer_layer_rule,
      ctx.issuer_layer.map(Into::into),
    ));
  }

  if let Some(dependency_rule) = &matcher.dependency {
    ensure_sync_matched!(dependency_rule.try_match_sync(ctx.dependency.as_str().into()));
  }

  if let Some(phase_rule) = &matcher.phase {
    ensure_sync_matched!(phase_rule.try_match_sync(ctx.phase.as_str().into()));
  }

  if let Some(description_data) = &matcher.description_data {
    if let Some(resource_description) = resource_data.description() {
      for (k, matcher) in description_data {
        let value = resource_description.get(k.split('.'));
        ensure_sync_matched!(check_optional_sync(
          matcher,
          value.as_deref().map(Into::into),
        ));
      }
    } else {
      for matcher in description_data.values() {
        ensure_sync_matched!(matcher.match_when_empty_sync());
      }
    }
  }

  if let Some(with) = &matcher.with {
    if let Some(attributes) = ctx.attributes {
      for (k, matcher) in with {
        ensure_sync_matched!(check_optional_sync(
          matcher,
          attributes.get(k).map(Into::into),
        ));
      }
    } else {
      for matcher in with.values() {
        ensure_sync_matched!(matcher.match_when_empty_sync());
      }
    }
  }

  matched_rules.push(module_rule.effect);
  if let Some(template) = &module_rule.r#as {
    resource_data.apply_rule_as(template);
  }

  if let Some(rules) = &module_rule.rules {
    match module_rules_matcher_sync(rules, ctx, resource_data, matched_rules) {
      Some(Ok(())) => {}
      Some(Err(err)) => return Some(Err(err)),
      None => return None,
    }
  }

  if let Some(one_of) = &module_rule.one_of {
    let mut matched_once = false;
    for rule in one_of {
      match module_rule_matcher_sync(rule, ctx, resource_data, matched_rules) {
        Some(Ok(true)) => {
          matched_once = true;
          break;
        }
        Some(Ok(false)) => {}
        Some(Err(err)) => return Some(Err(err)),
        None => return None,
      }
    }
    if !matched_once {
      return Some(Ok(false));
    }
  }

  Some(Ok(true))
}

#[async_recursion]
async fn module_rule_matcher_async<'ctx>(
  module_rule: &ModuleRule,
  ctx: &MatchContext<'ctx>,
  resource_data: &mut MatchResourceData<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Result<bool> {
  let matcher = &module_rule.matcher;
  if let Some(test_rule) = &matcher.rspack_resource {
    let input = resource_data.as_data_ref();
    if !test_rule.try_match(input).await? {
      return Ok(false);
    }
  }

  // Include all modules that pass test assertion. If you supply a Rule.test option, you cannot also supply a `Rule.resource`.
  // See: https://webpack.js.org/configuration/module/#ruletest
  let resource_path = resource_data
    .path()
    .unwrap_or_else(|| Utf8Path::new(""))
    .as_str();

  if let Some(test_rule) = &matcher.test
    && !test_rule.try_match(resource_path.into()).await?
  {
    return Ok(false);
  } else if let Some(resource_rule) = &matcher.resource
    && !resource_rule.try_match(resource_path.into()).await?
  {
    return Ok(false);
  }

  if let Some(include_rule) = &matcher.include
    && !include_rule.try_match(resource_path.into()).await?
  {
    return Ok(false);
  }

  if let Some(exclude_rule) = &matcher.exclude
    && exclude_rule.try_match(resource_path.into()).await?
  {
    return Ok(false);
  }

  if let Some(resource_query_rule) = &matcher.resource_query
    && !check_optional_async(resource_query_rule, resource_data.query().map(Into::into)).await?
  {
    return Ok(false);
  }

  if let Some(resource_fragment_condition) = &matcher.resource_fragment
    && !check_optional_async(
      resource_fragment_condition,
      resource_data.fragment().map(Into::into),
    )
    .await?
  {
    return Ok(false);
  }

  if let Some(mimetype_condition) = &matcher.mimetype
    && !check_optional_async(mimetype_condition, resource_data.mimetype().map(Into::into)).await?
  {
    return Ok(false);
  }

  if let Some(scheme_condition) = &matcher.scheme {
    let scheme = resource_data.get_scheme();
    if scheme.is_none() && !scheme_condition.match_when_empty().await? {
      return Ok(false);
    }
    if !scheme_condition.try_match(scheme.as_str().into()).await? {
      return Ok(false);
    }
  }

  if let Some(issuer_rule) = &matcher.issuer
    && !check_optional_async(issuer_rule, ctx.issuer.map(Into::into)).await?
  {
    return Ok(false);
  }

  if let Some(issuer_layer_rule) = &matcher.issuer_layer
    && !check_optional_async(issuer_layer_rule, ctx.issuer_layer.map(Into::into)).await?
  {
    return Ok(false);
  }

  if let Some(dependency_rule) = &matcher.dependency
    && !dependency_rule
      .try_match(ctx.dependency.as_str().into())
      .await?
  {
    return Ok(false);
  }

  if let Some(phase_rule) = &matcher.phase
    && !phase_rule.try_match(ctx.phase.as_str().into()).await?
  {
    return Ok(false);
  }

  if let Some(description_data) = &matcher.description_data {
    if let Some(resource_description) = resource_data.description() {
      for (k, matcher) in description_data {
        let value = resource_description.get(k.split('.'));
        if !check_optional_async(matcher, value.as_deref().map(Into::into)).await? {
          return Ok(false);
        }
      }
    } else {
      for matcher in description_data.values() {
        if !matcher.match_when_empty().await? {
          return Ok(false);
        }
      }
    }
  }

  if let Some(with) = &matcher.with {
    if let Some(attributes) = ctx.attributes {
      for (k, matcher) in with {
        if !check_optional_async(matcher, attributes.get(k).map(Into::into)).await? {
          return Ok(false);
        }
      }
    } else {
      for matcher in with.values() {
        if !matcher.match_when_empty().await? {
          return Ok(false);
        }
      }
    }
  }

  matched_rules.push(module_rule.effect);
  if let Some(template) = &module_rule.r#as {
    resource_data.apply_rule_as(template);
  }

  if let Some(rules) = &module_rule.rules {
    module_rules_matcher_async(rules, ctx, resource_data, matched_rules).await?;
  }

  if let Some(one_of) = &module_rule.one_of {
    let mut matched_once = false;
    for rule in one_of {
      if module_rule_matcher(rule, ctx, resource_data, matched_rules).await? {
        matched_once = true;
        break;
      }
    }
    if !matched_once {
      return Ok(false);
    }
  }

  Ok(true)
}
