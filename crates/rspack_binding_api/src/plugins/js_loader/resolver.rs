use std::{borrow::Cow, sync::Arc};

use concat_string::concat_string;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsOption, AsRefStr},
};
use rspack_core::{
  BoxLoader, Context, Loader, LoaderExecutionKind, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, ResolveResult, Resolver, Resource, RunnerContext,
};
use rspack_error::Result;
use rspack_hook::plugin_hook;
use rspack_paths::{InternedPath, Utf8Path};
use rspack_util::identifier::split_at_query_mark;

use super::{JsLoaderRspackPlugin, JsLoaderRspackPluginInner};

#[cacheable]
#[derive(Debug)]
pub struct JsLoader {
  path: String,
  query: Option<Box<str>>,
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

  fn build_dependencies(&self) -> &[InternedPath] {
    &self.build_dependencies
  }

  fn execution_kind(&self) -> LoaderExecutionKind {
    LoaderExecutionKind::JavaScript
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
  let (loader_path, rest) = split_at_query_mark(loader_request);
  let prev = Utf8Path::new(loader_path);
  #[cfg(feature = "test-loader")]
  if loader_request.starts_with("builtin:test") {
    return Ok(get_builtin_test_loader(loader_request));
  }

  let (result, dependencies) = resolver
    .resolve_with_context(context.as_std_path(), prev.as_str())
    .await;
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
        description_data,
        ..
      } = resource;
      // Pitfall: `Path::ends_with` is different from `str::ends_with`
      // So we need to convert `PathBuf` to `&str`
      // Use `str::ends_with` instead of `Path::extension` to avoid unnecessary allocation
      let path_str = path.as_str();

      let build_dependencies = if l.cache() {
        vec![InternedPath::from(Utf8Path::new(path_str).as_std_path())]
      } else {
        Vec::new()
      };

      let r#type = if path_str.ends_with(".mjs") {
        Some(Cow::Borrowed("module"))
      } else if path_str.ends_with(".cjs") {
        Some(Cow::Borrowed("commonjs"))
      } else {
        description_data.as_ref().and_then(|data| {
          data
            .get(["type"])
            .and_then(|t| t.as_str().map(|t| Cow::Owned(t.to_owned())))
        })
      };
      #[cfg(windows)]
      let loader_path = {
        // Node's module loader may interpret a namespaced drive path as only
        // its drive component. Filesystem access and cache versioning above
        // still use the original namespaced path.
        rspack_paths::strip_dos_device_path_prefix(path_str).into_owned()
      };
      #[cfg(not(windows))]
      let loader_path = path.into_string();

      // favor explicit loader query over aliased query, see webpack issue-3320
      let query = if let Some(rest) = rest
        && !rest.is_empty()
      {
        Some(rest.into())
      } else if !query.is_empty() {
        Some(query.into())
      } else {
        l.ident
          .as_ref()
          .map(|ident| concat_string!("??", ident.as_str()).into_boxed_str())
      };
      Ok(Some(Arc::new(JsLoader {
        path: loader_path,
        query,
        r#type,
        build_dependencies,
      })))
    }
    ResolveResult::Ignored => Ok(None),
  }
}
