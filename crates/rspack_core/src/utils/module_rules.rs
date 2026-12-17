use rspack_error::Result;
use rspack_loader_runner::{ResourceData, Scheme, get_scheme};
use rspack_paths::Utf8Path;
use smallvec::SmallVec;

use crate::{
  DataRef, DependencyCategory, Filename, ImportAttributes, ImportPhase, ModuleRule,
  ModuleRuleEffectIndices, PlaceholderKind, RuleSetConditionWithEmpty,
};

struct AsResource {
  path: String,
  resource: String,
}

struct MatchResource<'ctx> {
  base: &'ctx ResourceData,
  as_resource: Option<AsResource>,
}

impl<'ctx> MatchResource<'ctx> {
  fn new(base: &'ctx ResourceData) -> Self {
    Self {
      base,
      as_resource: None,
    }
  }

  fn path(&self) -> Option<&str> {
    match &self.as_resource {
      Some(as_resource) => Some(&as_resource.path),
      None => self.base.path().map(Utf8Path::as_str),
    }
  }

  fn get_scheme(&self) -> Scheme {
    match &self.as_resource {
      Some(as_resource) => get_scheme(&as_resource.path),
      None => self.base.get_scheme(),
    }
  }

  fn apply_rule_as(&mut self, template: &Filename) {
    let Some(resource_path) = self.path() else {
      return;
    };
    let Some(compiled) = template.compiled_template() else {
      return;
    };
    let path = compiled.render_with(|placeholder| match placeholder.kind() {
      PlaceholderKind::ResourcePath => Some(resource_path.into()),
      _ => None,
    });
    let query = self.base.query().unwrap_or_default();
    let fragment = self.base.fragment().unwrap_or_default();
    let resource = format!("{path}{query}{fragment}");
    self.as_resource = Some(AsResource { path, resource });
  }

  fn as_data_ref(&self) -> DataRef<'_> {
    match &self.as_resource {
      None => self.base.resource().into(),
      // A virtual path can contain delimiters. Pass its known parts directly.
      Some(as_resource) => DataRef::Resource {
        resource: &as_resource.resource,
        path: &as_resource.path,
        query: self.base.query().unwrap_or_default(),
        fragment: self.base.fragment().unwrap_or_default(),
      },
    }
  }
}

pub struct MatchContext<'ctx> {
  pub resource_data: &'ctx ResourceData,
  pub issuer: Option<&'ctx str>,
  pub issuer_layer: Option<&'ctx str>,
  pub dependency: DependencyCategory,
  pub phase: ImportPhase,
  pub attributes: Option<&'ctx ImportAttributes>,
}

pub async fn module_rules_matcher<'ctx>(
  rules: &[ModuleRule],
  ctx: &MatchContext<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Result<()> {
  match_module_rules(rules, ctx, matched_rules)
    .await
    .map(|_| ())
}

// A synchronous match can be replayed for another issuer when it never
// consulted an issuer condition. Track only rules actually visited.
pub(crate) async fn match_module_rules<'ctx>(
  rules: &[ModuleRule],
  ctx: &MatchContext<'ctx>,
  matched_rules: &mut ModuleRuleEffectIndices,
) -> Result<bool> {
  let mut reusable = true;
  enum RuleList<'a> {
    All(&'a [ModuleRule]),
    OneOf(&'a [ModuleRule]),
  }

  let mut resource_data = MatchResource::new(ctx.resource_data);
  let mut pending = SmallVec::<[RuleList; 4]>::new();
  pending.push(RuleList::All(rules));

  // Keep the cursor across JS callbacks. Only the current rule needs an
  // asynchronous condition check, not its ancestors or earlier siblings.
  while let Some(RuleList::All(rest) | RuleList::OneOf(rest)) = pending.last_mut() {
    let Some((rule, tail)) = rest.split_first() else {
      pending.pop();
      continue;
    };
    *rest = tail;
    reusable &= rule.matcher.issuer.is_none() && rule.matcher.issuer_layer.is_none();
    let matched = match match_conditions_sync(rule, ctx, &resource_data) {
      Some(result) => result?,
      None => {
        reusable = false;
        match_conditions_async(rule, ctx, &resource_data).await?
      }
    };
    if !matched {
      continue;
    }

    matched_rules.push(rule.effect);
    if let Some(template) = &rule.r#as {
      resource_data.apply_rule_as(template);
    }

    // A rule with a nested oneOf only succeeds when one of its alternatives
    // succeeds. A failed oneOf leaves the parent's remaining alternatives.
    if let Some(one_of) = &rule.one_of {
      pending.push(RuleList::OneOf(one_of));
    } else {
      while matches!(pending.last(), Some(RuleList::OneOf(_))) {
        pending.pop();
      }
    }

    // Run rules before oneOf. Their matches never select an alternative in
    // the enclosing list, so keep them in their own list.
    if let Some(children) = &rule.rules {
      pending.push(RuleList::All(children));
    }
  }
  Ok(reusable)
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

fn match_conditions_sync<'ctx>(
  module_rule: &ModuleRule,
  ctx: &MatchContext<'ctx>,
  resource_data: &MatchResource<'ctx>,
) -> Option<Result<bool>> {
  let matcher = &module_rule.matcher;
  if let Some(test_rule) = &matcher.rspack_resource {
    ensure_sync_matched!(test_rule.try_match_sync(resource_data.as_data_ref()));
  }

  let resource_path = resource_data.path().unwrap_or_default();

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
      ctx.resource_data.query().map(Into::into),
    ));
  }

  if let Some(resource_fragment_condition) = &matcher.resource_fragment {
    ensure_sync_matched!(check_optional_sync(
      resource_fragment_condition,
      ctx.resource_data.fragment().map(Into::into),
    ));
  }

  if let Some(mimetype_condition) = &matcher.mimetype {
    ensure_sync_matched!(check_optional_sync(
      mimetype_condition,
      ctx.resource_data.mimetype().map(Into::into),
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
    if let Some(resource_description) = ctx.resource_data.description() {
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

  Some(Ok(true))
}

async fn match_conditions_async<'ctx>(
  module_rule: &ModuleRule,
  ctx: &MatchContext<'ctx>,
  resource_data: &MatchResource<'ctx>,
) -> Result<bool> {
  let matcher = &module_rule.matcher;
  if let Some(test_rule) = &matcher.rspack_resource
    && !test_rule.try_match(resource_data.as_data_ref()).await?
  {
    return Ok(false);
  }

  // Include all modules that pass test assertion. If you supply a Rule.test option, you cannot also supply a `Rule.resource`.
  // See: https://webpack.js.org/configuration/module/#ruletest
  let resource_path = resource_data.path().unwrap_or_default();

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
    && !check_optional_async(
      resource_query_rule,
      ctx.resource_data.query().map(Into::into),
    )
    .await?
  {
    return Ok(false);
  }

  if let Some(resource_fragment_condition) = &matcher.resource_fragment
    && !check_optional_async(
      resource_fragment_condition,
      ctx.resource_data.fragment().map(Into::into),
    )
    .await?
  {
    return Ok(false);
  }

  if let Some(mimetype_condition) = &matcher.mimetype
    && !check_optional_async(
      mimetype_condition,
      ctx.resource_data.mimetype().map(Into::into),
    )
    .await?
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
    if let Some(resource_description) = ctx.resource_data.description() {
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

  Ok(true)
}
