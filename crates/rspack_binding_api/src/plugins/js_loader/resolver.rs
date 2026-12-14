use std::{borrow::Cow, sync::Arc};

use concat_string::concat_string;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  utils::PortablePath,
  with::{As, AsOption, AsRefStr},
};
use rspack_core::{
  BoxLoader, Context, Loader, LoaderExecutionKind, LoaderRequest, ModuleFactoryCreateData,
  ModuleRuleUseLoader, NormalModuleFactoryResolveLoader, ResolveResult, ResolvedFile, Resolver,
  RunnerContext, cache::is_node_package_path,
};
use rspack_error::Result;
use rspack_hook::plugin_hook;
use rspack_loader_runner::DescriptionData;
use rspack_paths::{InternedPath, Utf8Path, Utf8PathExt};
use rspack_util::identifier::split_at_query_mark;

use super::{JsLoaderRspackPlugin, JsLoaderRspackPluginInner};

#[cacheable]
#[derive(Debug)]
pub struct JsLoader {
  #[cacheable(with=As<PortablePath>)]
  path: InternedPath,
  query: Option<Box<str>>,
  cache_name: Option<Box<str>>,
  #[cacheable(with=AsOption<AsRefStr>)]
  r#type: Option<Cow<'static, str>>,
  build_dependencies: Vec<InternedPath>,
}

#[cacheable_dyn]
impl Loader<RunnerContext> for JsLoader {
  fn request(&self) -> LoaderRequest<'_> {
    LoaderRequest::File {
      path: &self.path,
      query: self.query.as_deref(),
    }
  }

  fn r#type(&self) -> Option<&str> {
    self.r#type.as_deref()
  }

  fn cache_name(&self) -> Option<&str> {
    self.cache_name.as_deref()
  }

  fn build_dependencies(&self) -> &[InternedPath] {
    &self.build_dependencies
  }

  fn execution_kind(&self) -> LoaderExecutionKind {
    LoaderExecutionKind::JavaScript { parallel: false }
  }
}

fn resolve_package_loader_name(
  path: &Utf8Path,
  description_data: Option<&DescriptionData>,
) -> Option<Box<str>> {
  let description_data = description_data?;
  let package_dir = description_data.path();
  if !is_node_package_path(package_dir) {
    return None;
  }
  let package_name = description_data.get(["name"])?;
  let package_name = package_name.as_str().filter(|name| !name.is_empty())?;
  let relative_path = path.strip_prefix(package_dir).ok()?;
  let relative_path = relative_path.to_slash();
  if relative_path.is_empty() {
    Some(package_name.into())
  } else {
    Some(concat_string!(package_name, "/", relative_path.as_ref()).into_boxed_str())
  }
}

#[cfg(feature = "test-loader")]
pub fn get_builtin_test_loader(builtin: &str) -> Option<BoxLoader> {
  if builtin.starts_with(rspack_loader_testing::SIMPLE_ASYNC_LOADER_REQUEST) {
    return Some(Arc::new(rspack_loader_testing::SimpleAsyncLoader));
  }
  if builtin.starts_with(rspack_loader_testing::SIMPLE_LOADER_REQUEST) {
    return Some(Arc::new(rspack_loader_testing::SimpleLoader));
  }
  if builtin.starts_with(rspack_loader_testing::PITCHING_LOADER_REQUEST) {
    return Some(Arc::new(rspack_loader_testing::PitchingLoader));
  }
  if builtin.starts_with(rspack_loader_testing::PASS_THROUGH_LOADER_REQUEST) {
    return Some(Arc::new(rspack_loader_testing::PassthroughLoader));
  }
  if builtin.starts_with(rspack_loader_testing::NO_PASS_THROUGH_LOADER_REQUEST) {
    return Some(Arc::new(rspack_loader_testing::NoPassthroughLoader));
  }
  if builtin.starts_with(rspack_loader_testing::DEPENDENCY_LOADER_REQUEST) {
    return Some(Arc::new(rspack_loader_testing::DependencyLoader));
  }
  None
}

#[plugin_hook(NormalModuleFactoryResolveLoader for JsLoaderRspackPlugin,tracing=false)]
pub(crate) async fn resolve_loader(
  &self,
  context: &Context,
  resolver: &Resolver,
  l: &ModuleRuleUseLoader,
  data: &mut ModuleFactoryCreateData,
) -> Result<Option<BoxLoader>> {
  let context = context.as_path();
  let loader_request = &l.loader;
  let (loader_path, explicit_query) = split_at_query_mark(loader_request);
  #[cfg(feature = "test-loader")]
  if loader_request.starts_with("builtin:test") {
    return Ok(get_builtin_test_loader(loader_request));
  }

  let (result, dependencies) = resolver.resolve_with_context(context, loader_path).await;
  data
    .file_dependencies
    .extend(dependencies.file_dependencies);
  data
    .missing_dependencies
    .extend(dependencies.missing_dependencies);
  let Ok(resolve_result) = result else {
    return Ok(None);
  };

  match resolve_result {
    ResolveResult::Resource(resource) => {
      let ResolvedFile {
        file,
        description_data,
      } = resource;
      let raw_path = file.path();
      let build_dependencies = if l.cache() {
        vec![raw_path.clone()]
      } else {
        Vec::new()
      };
      let cache_name = if l.cache() {
        resolve_package_loader_name(raw_path.as_path(), description_data.as_ref())
      } else {
        None
      };

      let r#type = if raw_path.as_str().ends_with(".mjs") {
        Some(Cow::Borrowed("module"))
      } else if raw_path.as_str().ends_with(".cjs") {
        Some(Cow::Borrowed("commonjs"))
      } else {
        description_data.as_ref().and_then(|data| {
          data
            .get(["type"])
            .and_then(|t| t.as_str().map(|t| Cow::Owned(t.to_owned())))
        })
      };
      // Favor an explicit loader query over an aliased query (webpack issue-3320).
      let query = if let Some(query) = explicit_query {
        Some(query.into())
      } else if let Some(query) = file.query().filter(|q| !q.is_empty()) {
        Some(query.into())
      } else {
        l.ident
          .as_ref()
          .map(|ident| concat_string!("??", ident.as_str()).into_boxed_str())
      };
      let raw_path = file.into_path();
      // Node's module loader can misread a namespaced drive path as just the drive.
      #[cfg(windows)]
      let path = if rspack_paths::dos_device_path_prefix_len(raw_path.as_str()) == 0 {
        raw_path
      } else {
        InternedPath::from(Utf8Path::new(
          rspack_paths::strip_dos_device_path_prefix(raw_path.as_str()).as_ref(),
        ))
      };
      #[cfg(not(windows))]
      let path = raw_path;

      Ok(Some(Arc::new(JsLoader {
        path,
        query,
        cache_name,
        r#type,
        build_dependencies,
      })))
    }
    ResolveResult::Ignored => Ok(None),
  }
}
