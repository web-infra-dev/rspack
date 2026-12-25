#[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
use std::any::TypeId;
use std::sync::Arc;

use rspack_core::{
  Content, FileResource, ModuleFactoryCreateData, NormalModuleFactoryResolveForScheme,
  NormalModuleReadResource, Plugin, ResourceData, Scheme,
};
use rspack_error::{Result, ToStringResultToRspackResultExt, error};
use rspack_fs::ReadableFileSystem;
use rspack_hook::{plugin, plugin_hook};
use rspack_paths::AssertUtf8;
#[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
use tokio::task::spawn_blocking;
use url::Url;

#[plugin]
#[derive(Debug, Default)]
pub struct FileUriPlugin;

#[plugin_hook(NormalModuleFactoryResolveForScheme for FileUriPlugin)]
async fn normal_module_factory_resolve_for_scheme(
  &self,
  _data: &mut ModuleFactoryCreateData,
  resource_data: &mut ResourceData,
  scheme: &Scheme,
) -> Result<Option<bool>> {
  if scheme.is_file() {
    let url = Url::parse(resource_data.resource()).to_rspack_result()?;
    let path = url
      .to_file_path()
      .map_err(|_| error!("Failed to get file path of {url}"))?
      .assert_utf8();
    let query = url.query().map(|q| format!("?{q}"));
    let fragment = url.fragment().map(|f| format!("#{f}"));
    resource_data.set_kind(FileResource::new(path));
    resource_data.set_query(query);
    resource_data.set_fragment(fragment);
    return Ok(Some(true));
  }
  Ok(None)
}

#[plugin_hook(NormalModuleReadResource for FileUriPlugin,tracing=false)]
async fn read_resource(
  &self,
  resource_data: &ResourceData,
  fs: &Arc<dyn ReadableFileSystem>,
) -> Result<Option<Content>> {
  if resource_data.get_scheme().is_none()
    && let Some(resource_path) = resource_data.path()
    && !resource_path.as_str().is_empty()
  {
    #[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
    let result = if fs.as_ref().type_id() == TypeId::of::<rspack_fs::NativeFileSystem>() {
      fs.read_sync(resource_path)
    } else {
      // Keep custom filesystems off the Tokio worker thread.
      let path = resource_path.to_owned();
      let fs = fs.clone();
      spawn_blocking(move || fs.read_sync(path.as_path()))
        .await
        .map_err(|e| error!("{e}, spawn task failed"))?
    };
    #[cfg(all(not(target_family = "wasm"), feature = "codspeed"))]
    // Keep CodSpeed benchmark file reads on the current runtime thread to avoid
    // Tokio blocking-pool scheduling noise in simulation measurements.
    let result = fs.read_sync(resource_path);
    #[cfg(target_family = "wasm")]
    // Keep WASI filesystem access on the current thread. Under node:wasi,
    // blocking workers may observe a different host-side WASI environment.
    let result = fs.read(resource_path).await;
    let result = result.map_err(|e| error!("{e}, failed to read {resource_path}"))?;
    return Ok(Some(Content::from(result)));
  }

  Ok(None)
}

impl Plugin for FileUriPlugin {
  fn name(&self) -> &'static str {
    "rspack.FileUriPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .resolve_for_scheme
      .tap(normal_module_factory_resolve_for_scheme::new(self));
    ctx
      .normal_module_hooks
      .read_resource
      .tap(read_resource::new(self));
    Ok(())
  }
}
