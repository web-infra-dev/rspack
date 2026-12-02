use std::{
  any::{Any, TypeId},
  sync::{Arc, LazyLock},
};

use rspack_util::fx_hash::FxDashMap;
#[cfg(allocative)]
use rspack_util::rspack_allocative;

use crate::CompilationId;

#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
#[derive(Clone)]
struct ErasedCompilationHooks(#[cfg_attr(allocative, allocative(skip))] Arc<dyn Any + Send + Sync>);

#[cfg_attr(allocative, rspack_allocative::root)]
static COMPILATION_HOOKS_MAP: LazyLock<FxDashMap<(CompilationId, TypeId), ErasedCompilationHooks>> =
  LazyLock::new(Default::default);

#[inline(never)]
fn get_or_insert_erased(
  id: CompilationId,
  type_id: TypeId,
  init: fn() -> Arc<dyn Any + Send + Sync>,
) -> Arc<dyn Any + Send + Sync> {
  let key = (id, type_id);
  if let Some(entry) = COMPILATION_HOOKS_MAP.get(&key) {
    return entry.0.clone();
  }
  COMPILATION_HOOKS_MAP
    .entry(key)
    .or_insert_with(|| ErasedCompilationHooks(init()))
    .0
    .clone()
}

#[inline(never)]
fn get_erased(id: CompilationId, type_id: TypeId) -> Option<Arc<dyn Any + Send + Sync>> {
  COMPILATION_HOOKS_MAP
    .get(&(id, type_id))
    .map(|entry| entry.0.clone())
}

#[inline(never)]
fn remove_erased(id: CompilationId, type_id: TypeId) {
  COMPILATION_HOOKS_MAP.remove(&(id, type_id));
}

fn downcast_hooks<T: Send + Sync + 'static>(erased: Arc<dyn Any + Send + Sync>) -> Arc<T> {
  Arc::downcast::<T>(erased).unwrap_or_else(|_| panic!("compilation hooks type mismatch"))
}

/// Returns the compilation hooks container for `id`, inserting `T::default()` if absent.
#[inline]
pub fn get_or_insert_compilation_hooks<T: Default + Send + Sync + 'static>(
  id: CompilationId,
) -> Arc<T> {
  let erased = get_or_insert_erased(id, TypeId::of::<T>(), || Arc::new(T::default()));
  downcast_hooks(erased)
}

/// Returns the compilation hooks container for `id` if already registered.
#[inline]
pub fn get_compilation_hooks<T: Send + Sync + 'static>(id: CompilationId) -> Option<Arc<T>> {
  get_erased(id, TypeId::of::<T>()).map(downcast_hooks)
}

/// Removes the compilation hooks container for `id` when clearing compilation caches.
#[inline]
pub fn remove_compilation_hooks<T: 'static>(id: CompilationId) {
  remove_erased(id, TypeId::of::<T>());
}
