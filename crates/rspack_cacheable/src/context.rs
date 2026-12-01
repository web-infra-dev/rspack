use std::{any::Any, ops::Deref};

use camino::{Utf8Path, Utf8PathBuf};
use rkyv::{
  de::{ErasedPtr, Pooling, PoolingState},
  ser::{Sharing, sharing::SharingState},
};

use crate::error::{Error, Result};

const CONTEXT_ADDR: usize = 0;
unsafe fn default_drop(_: ErasedPtr) {}

/// A path re-rooted relative to a named logical project root.
#[crate::enable_cacheable(crate = crate, hashable)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RootedPath {
  pub root: String,
  pub rel_path: String,
}

/// Maps host absolute paths to named logical project roots and restores them on deserialize.
pub trait ProjectRoots {
  /// Re-roots an absolute path into a `RootedPath`.
  ///
  /// Returns `None` for non-absolute paths or paths outside all configured roots
  /// (implementations may log a deduplicated warning for unrooted absolute paths).
  fn re_root(&self, path: &Utf8Path) -> Option<RootedPath>;

  /// Resolves a `RootedPath` back into a host absolute `Utf8PathBuf`.
  fn resolve(&self, path: &RootedPath) -> Result<Utf8PathBuf>;
}

pub trait CacheableContext: Any {
  /// Returns the project roots table used for re-rooting paths relative to configured project roots.
  ///
  /// `Some` enables re-rooting relative to configured roots, while `None` keeps paths in
  /// their native representation.
  fn project_roots(&self) -> Option<&dyn ProjectRoots> {
    None
  }
}

// Implement for unit type for convenience in tests and simple cases
impl CacheableContext for () {}

/// A context wrapper that provides shared context methods
pub struct ContextGuard<'a> {
  context: &'a dyn CacheableContext,
}

impl<'a> Deref for ContextGuard<'a> {
  type Target = dyn CacheableContext;
  fn deref(&self) -> &Self::Target {
    self.context
  }
}

impl<'a> ContextGuard<'a> {
  pub fn new(context: &'a dyn CacheableContext) -> Self {
    Self { context }
  }

  pub fn add_to_sharing<S: Sharing<Error> + ?Sized>(&self, sharing: &mut S) -> Result<()> {
    sharing.start_sharing(CONTEXT_ADDR);
    sharing.finish_sharing(CONTEXT_ADDR, self as *const _ as usize)
  }

  pub fn sharing_guard<S: Sharing<Error> + ?Sized>(sharing: &'a mut S) -> Result<&'a Self> {
    match sharing.start_sharing(CONTEXT_ADDR) {
      SharingState::Finished(addr) => {
        let guard: &Self = unsafe { &*(addr as *const Self) };
        Ok(guard)
      }
      _ => Err(Error::NoContext),
    }
  }

  pub fn add_to_pooling<P: Pooling<Error> + ?Sized>(&self, pooling: &mut P) -> Result<()> {
    unsafe {
      let ctx_ptr = ErasedPtr::new(self as *const _ as *mut ());
      pooling.start_pooling(CONTEXT_ADDR);
      pooling.finish_pooling(CONTEXT_ADDR, ctx_ptr, default_drop)
    }
  }

  pub fn pooling_guard<P: Pooling<Error> + ?Sized>(pooling: &'a mut P) -> Result<&'a Self> {
    match pooling.start_pooling(CONTEXT_ADDR) {
      PoolingState::Finished(ptr) => {
        let guard: &Self = unsafe { &*(ptr.data_address() as *const Self) };
        Ok(guard)
      }
      _ => Err(Error::NoContext),
    }
  }

  pub fn downcast_context<T: 'static>(&'a self) -> Result<&'a T> {
    (self.context as &dyn Any)
      .downcast_ref()
      .ok_or(Error::NoContext)
  }
}
