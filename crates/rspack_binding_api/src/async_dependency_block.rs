use std::{
  cell::RefCell,
  sync::{Arc, Weak},
};

use napi_derive::napi;
use rspack_core::{AsyncDependenciesBlockRef, CompilationId, DependenciesBlock as _};
use rspack_napi::{OneShotInstanceRef, napi::bindgen_prelude::*};
use rustc_hash::FxHashMap as HashMap;

use crate::dependency::DependencyWrapper;

// The JS wrapper accesses the block directly without extending its lifetime.
#[napi]
pub struct AsyncDependenciesBlock {
  pub(crate) block_id: rspack_core::AsyncDependenciesBlockId,
  block: Weak<rspack_core::AsyncDependenciesBlock>,
  compilation_id: Option<CompilationId>,
}

impl AsyncDependenciesBlock {
  // rebuildModule can replace a block without changing its ID.
  fn references(&self, block: &rspack_core::AsyncDependenciesBlock) -> bool {
    std::ptr::eq(self.block.as_ptr(), block)
  }

  pub(crate) fn is_current(&self, compilation: &rspack_core::Compilation) -> bool {
    self.compilation_id == Some(compilation.id())
      && compilation
        .try_get_module_graph()
        .and_then(|graph| graph.block_by_id(&self.block_id))
        .is_some_and(|block| self.references(block))
  }

  #[cold]
  #[inline(never)]
  fn released_error(&self) -> napi::Error {
    napi::Error::from_reason(format!(
      "Unable to access async dependencies block with id = {:?} now. The block has been released on the Rust side.",
      self.block_id
    ))
  }

  fn upgrade(&self) -> napi::Result<AsyncDependenciesBlockRef> {
    self.block.upgrade().ok_or_else(|| self.released_error())
  }
}

#[napi]
impl AsyncDependenciesBlock {
  #[napi(getter, ts_return_type = "Dependency[]")]
  pub fn dependencies(&self) -> napi::Result<Vec<DependencyWrapper>> {
    Ok(
      self
        .upgrade()?
        .get_dependencies()
        .iter()
        .map(|dep| DependencyWrapper::new(dep.clone(), self.compilation_id))
        .collect(),
    )
  }

  #[napi(getter, ts_return_type = "AsyncDependenciesBlock[]")]
  pub fn blocks(&self) -> napi::Result<Vec<AsyncDependenciesBlockWrapper>> {
    Ok(
      self
        .upgrade()?
        .get_blocks()
        .iter()
        .map(|block| AsyncDependenciesBlockWrapper::new(block.clone(), self.compilation_id))
        .collect(),
    )
  }
}

type BlockInstanceRefs =
  rspack_core::AsyncDependenciesBlockIdMap<OneShotInstanceRef<AsyncDependenciesBlock>>;

type BlockInstanceRefsByCompilationId = RefCell<HashMap<CompilationId, BlockInstanceRefs>>;

thread_local! {
  static BLOCK_INSTANCE_REFS: BlockInstanceRefsByCompilationId = Default::default();
}

pub struct AsyncDependenciesBlockWrapper {
  block: AsyncDependenciesBlockRef,
  compilation_id: Option<CompilationId>,
}

impl AsyncDependenciesBlockWrapper {
  pub fn new(block: AsyncDependenciesBlockRef, compilation_id: Option<CompilationId>) -> Self {
    Self {
      block,
      compilation_id,
    }
  }

  pub fn cleanup_last_compilation(compilation_id: CompilationId) {
    BLOCK_INSTANCE_REFS.with(|refs| {
      let mut refs_by_compilation_id = refs.borrow_mut();
      refs_by_compilation_id.remove(&compilation_id)
    });
  }
}

impl ToNapiValue for AsyncDependenciesBlockWrapper {
  unsafe fn to_napi_value(
    env: napi::sys::napi_env,
    val: Self,
  ) -> napi::Result<napi::sys::napi_value> {
    unsafe {
      let block_id = val.block.identifier();
      let create_block = || AsyncDependenciesBlock {
        block_id,
        block: Arc::downgrade(&val.block),
        compilation_id: val.compilation_id,
      };
      let Some(compilation_id) = val.compilation_id else {
        return AsyncDependenciesBlock::to_napi_value(env, create_block());
      };
      BLOCK_INSTANCE_REFS.with(|refs| {
        let mut refs_by_compilation_id = refs.borrow_mut();
        let refs = refs_by_compilation_id.entry(compilation_id).or_default();
        if let Some(existing) = refs.get(&block_id)
          && existing.references(&val.block)
        {
          return ToNapiValue::to_napi_value(env, existing);
        }
        let instance = OneShotInstanceRef::new(env, create_block())?;
        let result = ToNapiValue::to_napi_value(env, &instance)?;
        refs.insert(block_id, instance);
        Ok(result)
      })
    }
  }
}
