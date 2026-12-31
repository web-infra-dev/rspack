use std::{any::Any, mem};

/// Replace `dest` and drop the old value off-thread on native builds.
/// On wasm, a blocking worker may run under a different node:wasi host.
/// CodSpeed also keeps destruction inline to reduce scheduling noise.
pub fn fast_set<T>(dest: &mut T, src: T)
where
  T: Send + 'static,
{
  let old = mem::replace(dest, src);
  cfg_select! {
    any(target_family = "wasm", feature = "codspeed") => drop(old),
    _ => fast_drop(Box::new(old)),
  }
}

/// Erase the value type so Tokio generates only one blocking task implementation.
pub(crate) fn fast_drop(old: Box<dyn Any + Send>) {
  cfg_select! {
    any(target_family = "wasm", feature = "codspeed") => drop(old),
    _ => {
      tokio::task::spawn_blocking(|| drop(old));
    }
  }
}
