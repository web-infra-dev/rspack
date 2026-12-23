use std::{cell::Cell, fmt};

use rspack_error::Result;
use swc_next_allocator::Allocator;
use thread_local::ThreadLocal;

use crate::InitFragmentBuffer;

/// Shared by both batches of a single code generation pass, including nested
/// concatenation jobs. Dropping the pass releases the buffers on all workers.
#[derive(Default)]
pub struct CodeGenerationResources {
  javascript: ThreadLocal<Cell<JavaScriptScratch>>,
  analysis: ThreadLocal<Cell<ScopeAnalysisScratch>>,
}

impl fmt::Debug for CodeGenerationResources {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CodeGenerationResources")
      .finish_non_exhaustive()
  }
}

#[derive(Default)]
pub struct JavaScriptScratch {
  pub init_fragments: InitFragmentBuffer,
  pub export_path: Vec<u8>,
}

#[derive(Default)]
struct ScopeAnalysisScratch {
  text: String,
  allocator: Allocator,
}

impl CodeGenerationResources {
  /// Only lend scratch to synchronous code. Taking the slot leaves independent
  /// storage for reentrant calls. On error, discard the unfinished buffers.
  pub fn with_javascript<T>(
    &self,
    generate: impl FnOnce(&mut JavaScriptScratch) -> Result<T>,
  ) -> Result<T> {
    let slot = self.javascript.get_or_default();
    let mut scratch = slot.take();
    let result = generate(&mut scratch)?;
    // Each group and end content corresponds to at least one fragment.
    if scratch.init_fragments.fragments.capacity() > 128 {
      scratch.init_fragments = InitFragmentBuffer::default();
    }
    if scratch.export_path.capacity() > 4 * 1024 {
      scratch.export_path = Vec::new();
    }
    slot.set(scratch);
    Ok(result)
  }

  pub(crate) fn with_scope_analysis<T>(
    &self,
    analyze: impl FnOnce(&mut String, &Allocator) -> Result<T>,
  ) -> Result<T> {
    let slot = self.analysis.get_or_default();
    let mut scratch = slot.take();
    let result = analyze(&mut scratch.text, &scratch.allocator)?;
    scratch.text.clear();
    if scratch.text.capacity() > 128 * 1024 {
      scratch.text = String::new();
    }
    // SWC retains the largest arena chunk on reset. Release unusually large
    // chunks so one outlier cannot pin that much memory on every worker.
    scratch.allocator.reset();
    if scratch.allocator.allocated_bytes() > 512 * 1024 {
      scratch.allocator = Allocator::new();
    }
    slot.set(scratch);
    Ok(result)
  }
}
