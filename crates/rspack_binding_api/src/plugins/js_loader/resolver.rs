use std::{borrow::Cow, sync::Arc};

use concat_string::concat_string;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsOption, AsRefStr},
};
use rspack_core::{
  BoxLoader, Context, Loader, LoaderExecutionKind, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, ResolveResult, Resolver, Resource, RunnerContext,
  cache::is_node_package_path,
};
use rspack_error::Result;
use rspack_hook::plugin_hook;
use rspack_loader_runner::DescriptionData;
use rspack_paths::{InternedPath, Utf8Path, Utf8PathExt};
use rspack_util::identifier::{
  escape_request_nuls, format_resolved_request, split_at_query_mark, unescape_request_component,
};

use super::{JsLoaderRspackPlugin, JsLoaderRspackPluginInner};

#[cacheable]
#[derive(Debug)]
pub struct JsLoader {
  path: String,
  query: Option<Box<str>>,
  cache_name: Option<Box<str>>,
  #[cacheable(with=AsOption<AsRefStr>)]
  r#type: Option<Cow<'static, str>>,
  build_dependencies: Vec<InternedPath>,
}

#[cacheable_dyn]
impl Loader<RunnerContext> for JsLoader {
  fn request(&self) -> Cow<'_, str> {
    match self.query.as_deref() {
      Some(query) => Cow::Owned(concat_string!(&self.path, query)),
      None => Cow::Borrowed(&self.path),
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
    LoaderExecutionKind::JavaScript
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
      let Resource {
        path,
        query,
        fragment,
        description_data,
      } = resource;
      let build_dependencies = if l.cache() {
        vec![InternedPath::from(path.as_path())]
      } else {
        Vec::new()
      };
      let cache_name = if l.cache() {
        resolve_package_loader_name(path.as_path(), description_data.as_ref())
      } else {
        None
      };

      let mut path = path.into_string();
      // Like webpack's parseResourceWithoutFragment, include the fragment in the
      // loader path or query according to its position in the resolved request.
      let resolved_query = if query.is_empty() && fragment.is_empty() {
        None
      } else {
        let request = format_resolved_request(&path, &query, &fragment);
        let (resolved_path, resolved_query) = split_at_query_mark(&request);
        path = unescape_request_component(resolved_path).into_owned();
        resolved_query.map(Box::<str>::from)
      };
      let r#type = if path.ends_with(".mjs") {
        Some(Cow::Borrowed("module"))
      } else if path.ends_with(".cjs") {
        Some(Cow::Borrowed("commonjs"))
      } else {
        description_data.as_ref().and_then(|data| {
          data
            .get(["type"])
            .and_then(|t| t.as_str().map(|t| Cow::Owned(t.to_owned())))
        })
      };
      // Node's module loader can misread a namespaced drive path as just the drive.
      #[cfg(windows)]
      let path = if rspack_paths::dos_device_path_prefix_len(&path) == 0 {
        path
      } else {
        rspack_paths::strip_dos_device_path_prefix(&path).into_owned()
      };

      // Favor an explicit loader query over an aliased query (webpack issue-3320).
      let query = explicit_query
        .map(Box::<str>::from)
        .or(resolved_query)
        .or_else(|| {
          l.ident
            .as_ref()
            .map(|ident| concat_string!("??", escape_request_nuls(ident)).into_boxed_str())
        });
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
