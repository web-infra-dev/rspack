mod compilation_hooks_map;
mod context;
mod plugin_driver;

use std::fmt;

pub use compilation_hooks_map::*;
pub use context::*;
pub use plugin_driver::*;
use rspack_error::Result;

use crate::CompilationId;

pub trait Plugin: fmt::Debug + Send + Sync {
  fn name(&self) -> &'static str {
    "unknown"
  }

  fn apply(&self, _ctx: &mut ApplyContext) -> Result<()> {
    Ok(())
  }

  fn clear_cache(&self, _id: CompilationId) {}
}

pub type BoxPlugin = Box<dyn Plugin>;

pub trait PluginExt {
  fn boxed(self) -> BoxPlugin;
}

impl<T: Plugin + 'static> PluginExt for T {
  fn boxed(self) -> BoxPlugin {
    Box::new(self)
  }
}
