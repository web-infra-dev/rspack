use std::sync::Arc;
#[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
use std::sync::{
  OnceLock,
  atomic::{AtomicUsize, Ordering},
};

use rspack_core::{
  Content, FileResource, ModuleFactoryCreateData, NormalModuleFactoryResolveForScheme,
  NormalModuleReadResource, Plugin, ResourceData, Scheme,
};
use rspack_error::{Result, ToStringResultToRspackResultExt, error};
use rspack_fs::ReadableFileSystem;
use rspack_hook::{plugin, plugin_hook};
use rspack_paths::AssertUtf8;
#[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
use tokio::{
  runtime::Handle,
  sync::{Semaphore, SemaphorePermit},
  task::{block_in_place, spawn_blocking},
};
use url::Url;

#[cfg(any(target_family = "wasm", feature = "codspeed"))]
#[plugin]
#[derive(Debug, Default)]
pub struct FileUriPlugin;

#[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
#[plugin]
#[derive(Debug, Default)]
pub struct FileUriPlugin {
  queued_reads: AtomicUsize,
  in_place_read_permits: OnceLock<Semaphore>,
}

#[cfg(all(not(target_family = "wasm"), not(feature = "codspeed")))]
impl FileUriPlugin {
  fn try_acquire_in_place_read(&self) -> Option<SemaphorePermit<'_>> {
    // A wide dependency frontier can enqueue thousands of reads before the
    // blocking pool catches up. Keep short bursts on the pool: handing off a
    // Tokio worker costs more than waiting for those reads.
    const MIN_QUEUED_READS: usize = 2048;
    const MIN_WORKERS: usize = 8;
    const RESERVED_WORKERS: usize = 4;
    const MAX_IN_PLACE_READS: usize = 12;

    if self.queued_reads.load(Ordering::Relaxed) < MIN_QUEUED_READS {
      return None;
    }
    let workers = Handle::current().metrics().num_workers();
    if workers < MIN_WORKERS {
      return None;
    }
    self
      .in_place_read_permits
      .get_or_init(|| {
        // Respect explicit blocking limits and reserve workers for graph work.
        let limit = if std::env::var_os("RSPACK_BLOCKING_THREADS").is_some() {
          0
        } else {
          (workers - RESERVED_WORKERS).min(MAX_IN_PLACE_READS)
        };
        Semaphore::new(limit)
      })
      .try_acquire()
      .ok()
  }
}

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
    let result = if let Some(_permit) = self.try_acquire_in_place_read()
      && fs.can_read_in_place()
    {
      block_in_place(|| fs.read_sync(resource_path))
    } else {
      let path = resource_path.to_owned();
      let fs = fs.clone();
      let state = self.inner().clone();
      // Count only reads waiting to start, excluding slow reads and completed
      // reads whose futures haven't been polled again yet.
      state.queued_reads.fetch_add(1, Ordering::Relaxed);
      spawn_blocking(move || {
        state.queued_reads.fetch_sub(1, Ordering::Relaxed);
        fs.read_sync(path.as_path())
      })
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
