use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use rspack_core::{
  Dependency, DependencyRef, ModuleFactoryCreateData, Request, ResolveOptionsWithDependencyType,
  ResolveResult, Resolver, resolver::ResolveInnerError,
};

use crate::{
  dependency::{MockModuleIdDependency, RstestImportDependency},
  init_fragment_ext::is_import_mock_attr,
};

pub(crate) const MOCK_TARGET_REQUEST_PREFIX: &str = "\0rstest_mock_target:\0";

pub(crate) fn calc_default_mocked_target(value: &str, manual_mock_root: &str) -> Utf8PathBuf {
  // node:foo will be mocked to `__mocks__/foo`.
  let stripped = value.strip_prefix("node:").unwrap_or(value);
  let path_buf = Utf8PathBuf::from(stripped);

  if stripped.starts_with('.') {
    // Keep using sibling `__mocks__` by default. Directory-entry mocks are
    // rewritten later in NMF with the actual resolver result.
    path_buf.parent().map_or_else(
      || Utf8PathBuf::from("__mocks__").join(&path_buf),
      |p| {
        p.join("__mocks__")
          .join(path_buf.file_name().unwrap_or_default())
      },
    )
  } else {
    // Mock non-relative request to `manual_mock_root` directory.
    Utf8PathBuf::from(manual_mock_root).join(&path_buf)
  }
}

pub(crate) fn is_synthetic_mock_dep(data: &ModuleFactoryCreateData) -> bool {
  data
    .request
    .as_str()
    .starts_with(MOCK_TARGET_REQUEST_PREFIX)
    || data.dependencies.first().is_some_and(|dep| {
      dep
        .downcast_ref::<MockModuleIdDependency>()
        .is_some_and(MockModuleIdDependency::has_missing_module_fallback)
        || dep
          .downcast_ref::<RstestImportDependency>()
          .is_some_and(|dep| is_import_mock_attr(dep.get_attributes()))
    })
}

fn is_not_found_err(result: &Result<ResolveResult, ResolveInnerError>) -> bool {
  matches!(
    result,
    Err(ResolveInnerError::RspackResolver(
      rspack_resolver::ResolveError::NotFound(_)
        | rspack_resolver::ResolveError::MatchedAliasNotFound(_, _)
    ))
  )
}

async fn resolve_with_deps(
  resolver: &Resolver,
  data: &mut ModuleFactoryCreateData,
  request: &str,
) -> Result<ResolveResult, ResolveInnerError> {
  let (result, dependencies) = resolver
    .resolve_with_context(data.context.as_ref(), request)
    .await;
  data.add_file_dependencies(dependencies.file_dependencies);
  data.add_missing_dependencies(dependencies.missing_dependencies);
  result
}

fn resolve_directory_mock_target(
  request: &Utf8Path,
  context: &Utf8Path,
  resolved_path: &Utf8Path,
  main_files: impl Iterator<Item = String>,
) -> Option<Utf8PathBuf> {
  let requested_path = context.join(request);
  let resolved_parent = resolved_path.parent()?;
  if resolved_parent != requested_path {
    return None;
  }

  let resolved_stem = resolved_path.file_stem()?;
  main_files
    .into_iter()
    .find(|main_file| main_file == resolved_stem)
    .map(|main_file| request.join("__mocks__").join(main_file))
}

pub(crate) async fn resolve_mock_request(
  manual_mock_root: &str,
  data: &mut ModuleFactoryCreateData,
) -> Option<bool> {
  let dep = data.dependencies.first()?;
  let dependency_category = *dep.category();
  let is_mock_module_id_with_fallback = dep
    .downcast_ref::<MockModuleIdDependency>()
    .is_some_and(MockModuleIdDependency::has_missing_module_fallback);
  let rstest_import_dep = dep.downcast_ref::<RstestImportDependency>();
  let has_missing_module_fallback = is_mock_module_id_with_fallback
    || rstest_import_dep.is_some_and(|dep| is_import_mock_attr(dep.get_attributes()));
  let raw_request = data.request.clone();
  let request = raw_request.as_str();
  let mock_target = request.strip_prefix(MOCK_TARGET_REQUEST_PREFIX);
  let is_direct_manual_mock_target =
    (rstest_import_dep.is_some() || is_mock_module_id_with_fallback) && mock_target.is_none();

  let resolve_dep = ResolveOptionsWithDependencyType {
    resolve_options: data
      .resolve_options
      .clone()
      .map(|options| Box::new(Arc::unwrap_or_clone(options))),
    resolve_to_context: false,
    dependency_category,
  };
  let resolver = data.resolver_factory().get(resolve_dep);

  // These dependencies already carry their manual mock target as the
  // dependency request. Resolve it directly so a missing manual mock can
  // fall through to the runtime registry without manufacturing another
  // `__mocks__` path from the original request.
  if is_direct_manual_mock_target {
    let result = resolve_with_deps(&resolver, data, request).await;
    if is_not_found_err(&result) {
      return Some(false);
    }
    return None;
  }

  let request = mock_target.unwrap_or(request);
  let stripped = request.strip_prefix("node:").unwrap_or(request);
  let is_relative = stripped.starts_with('.');
  let default_target = calc_default_mocked_target(request, manual_mock_root);

  let resolved_directory_target = if is_relative {
    let resolve_result = resolve_with_deps(&resolver, data, stripped).await;
    match resolve_result {
      Ok(ResolveResult::Resource(resource)) => resolve_directory_mock_target(
        Utf8Path::new(stripped),
        data.context.as_ref(),
        resource.file.path(),
        resolver.options().main_files().cloned(),
      ),
      _ => None,
    }
  } else {
    None
  };

  let mut resolved_request = resolved_directory_target
    .unwrap_or(default_target)
    .to_string();

  let mut manual_mock_result = resolve_with_deps(&resolver, data, &resolved_request).await;

  // Keep project-level mocks authoritative, including for aliases and workspace packages.
  // Only a missing mock should fall through; other resolver errors must remain visible.
  if !is_relative && is_not_found_err(&manual_mock_result) {
    let resolve_result = resolve_with_deps(&resolver, data, stripped).await;

    if let Ok(ResolveResult::Resource(resource)) = resolve_result
      && let (Some(parent), Some(file_name)) = (
        resource.file.path().parent(),
        resource.file.path().file_name(),
      )
    {
      resolved_request = parent.join("__mocks__").join(file_name).to_string();
      manual_mock_result = resolve_with_deps(&resolver, data, &resolved_request).await;

      // Preserve format-specific mocks before trying a shared mock via resolve.extensions.
      if is_not_found_err(&manual_mock_result)
        && let Some(stem) = resource.file.path().file_stem()
        && stem != file_name
      {
        resolved_request = parent.join("__mocks__").join(stem).to_string();
        manual_mock_result = resolve_with_deps(&resolver, data, &resolved_request).await;
      }
    }
  }

  if is_not_found_err(&manual_mock_result) && has_missing_module_fallback {
    return Some(false);
  }

  if let Some(dep) = data
    .dependencies
    .first()
    .and_then(|dep| dep.downcast_ref::<MockModuleIdDependency>())
  {
    data.dependencies[0] = DependencyRef::new(dep.with_request(resolved_request.clone()));
  }
  data.request = Request::parse(&resolved_request);

  None
}
