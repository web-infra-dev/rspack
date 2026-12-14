use std::{sync::Mutex, time::Instant};

use rspack_core::{
  ApplyContext, Compilation, CompilationParams, CompilerClose, CompilerDone, CompilerFailed,
  CompilerThisCompilation, Plugin,
};
use rspack_error::{Error, Result};
use rspack_hook::{plugin, plugin_hook};

/// Drives the cache for standalone Rust compilers. JS manages its shared cache separately.
#[plugin]
#[derive(Debug, Default)]
pub(super) struct CacheLifecyclePlugin {
  build_start: Mutex<Option<Instant>>,
}

impl CacheLifecyclePlugin {
  fn begin_idle(&self, compilation: &Compilation) {
    let start = *self.build_start.lock().expect("build start lock poisoned");
    if let Some(start) = start {
      compilation.cache.begin_idle(start.elapsed());
    }
  }
}

#[plugin_hook(CompilerThisCompilation for CacheLifecyclePlugin, stage = i32::MIN)]
async fn this_compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  let mut start = self.build_start.lock().expect("build start lock poisoned");
  // A fresh cache is already active. Keep the first build's metadata lookup statistics.
  if start.replace(Instant::now()).is_some() {
    compilation.cache.end_idle();
  }
  Ok(())
}

#[plugin_hook(CompilerDone for CacheLifecyclePlugin, stage = i32::MAX)]
async fn done(&self, compilation: &Compilation) -> Result<()> {
  self.begin_idle(compilation);
  Ok(())
}

#[plugin_hook(CompilerFailed for CacheLifecyclePlugin, stage = i32::MAX)]
async fn failed(&self, compilation: &Compilation, _error: &Error) -> Result<()> {
  self.begin_idle(compilation);
  Ok(())
}

#[plugin_hook(CompilerClose for CacheLifecyclePlugin, stage = i32::MIN)]
async fn close(&self, compilation: &Compilation) -> Result<()> {
  compilation.cache.shutdown().await;
  Ok(())
}

impl Plugin for CacheLifecyclePlugin {
  fn name(&self) -> &'static str {
    "CacheLifecyclePlugin"
  }

  fn apply(&self, ctx: &mut ApplyContext<'_>) -> Result<()> {
    ctx
      .compiler_hooks
      .this_compilation
      .tap(this_compilation::new(self));
    ctx.compiler_hooks.done.tap(done::new(self));
    ctx.compiler_hooks.failed.tap(failed::new(self));
    ctx.compiler_hooks.close.tap(close::new(self));
    Ok(())
  }
}
