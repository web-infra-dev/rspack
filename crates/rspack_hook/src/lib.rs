use async_trait::async_trait;
use rspack_error::Result;
use rspack_sort::SortExt;

pub struct HookMetadata {
  pub name: &'static str,
}

pub struct HookCommon {
  metadata: HookMetadata,
  tap_stages: Vec<i32>,
  interceptor_count: usize,
}

impl HookCommon {
  pub fn new(name: &'static str) -> Self {
    Self {
      metadata: HookMetadata { name },
      tap_stages: Vec::new(),
      interceptor_count: 0,
    }
  }

  pub fn name(&self) -> &'static str {
    self.metadata.name
  }

  pub fn tap_stages(&self) -> &[i32] {
    &self.tap_stages
  }

  pub fn insert_tap_stage(&mut self, index: usize, stage: i32) {
    self.tap_stages.insert(index, stage);
  }

  pub fn tap_insert_position(&self, stage: i32) -> usize {
    self.tap_stages.partition_point(|&current| current <= stage)
  }

  // Keep stage lookup and insertion shared across the generated hook types.
  #[inline(never)]
  pub fn register_tap(&mut self, stage: i32) -> usize {
    // Equal stages run in registration order, so they can also be appended.
    if self.tap_stages.last().is_none_or(|&last| last <= stage) {
      let index = self.tap_stages.len();
      self.tap_stages.push(stage);
      return index;
    }

    let index = self.tap_insert_position(stage);
    self.insert_tap_stage(index, stage);
    index
  }

  pub fn increment_interceptor_count(&mut self) {
    self.interceptor_count += 1;
  }

  pub fn interceptor_count(&self) -> usize {
    self.interceptor_count
  }

  pub fn used_stages(&self) -> Vec<i32> {
    let mut used_stages = self.tap_stages.clone();
    // tap_stages is kept sorted by stage, so duplicate stages are adjacent.
    used_stages.dedup();
    used_stages
  }

  pub fn is_empty(&self) -> bool {
    self.tap_stages.is_empty() && self.interceptor_count == 0
  }
}

pub fn sort_indices_by_stage(stages: &[i32]) -> Vec<u16> {
  debug_assert!(stages.len() <= HookTapIndex::INDEX_LIMIT);
  let mut indices: Vec<_> = (0..stages.len()).map(|index| index as u16).collect();
  indices.sort_insertion_by_key(|&index| {
    let index = index as usize;
    (stages[index], index)
  });
  debug_assert!(indices.is_sorted_by_key(|&index| {
    let index = index as usize;
    (stages[index], index)
  }));
  indices
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookTapIndex(u16);

impl HookTapIndex {
  const INTERCEPT_FLAG: u16 = 1 << 15;
  const INDEX_MASK: u16 = !Self::INTERCEPT_FLAG;
  const INDEX_LIMIT: usize = Self::INDEX_MASK as usize + 1;

  pub fn tap(index: u16) -> Self {
    debug_assert!(index <= Self::INDEX_MASK);
    Self(index)
  }

  pub fn intercept(index: u16) -> Self {
    debug_assert!(index <= Self::INDEX_MASK);
    Self(Self::INTERCEPT_FLAG | index)
  }

  pub fn is_tap(self) -> bool {
    self.0 & Self::INTERCEPT_FLAG == 0
  }

  pub fn index(self) -> usize {
    (self.0 & Self::INDEX_MASK) as usize
  }
}

pub struct MergedTapIndicesByStage<'a> {
  base_stages: &'a [i32],
  additional_stages: &'a [i32],
  additional_order: Vec<u16>,
  base_index: u16,
  additional_cursor: u16,
}

pub fn merged_tap_indices_by_stage<'a>(
  base_stages: &'a [i32],
  additional_stages: &'a [i32],
) -> MergedTapIndicesByStage<'a> {
  debug_assert!(base_stages.len() <= HookTapIndex::INDEX_LIMIT);
  debug_assert!(additional_stages.len() <= HookTapIndex::INDEX_LIMIT);
  debug_assert!(base_stages.is_sorted());
  // JS registers taps in stage order. Only out-of-order taps need a permutation.
  let additional_order = if additional_stages.is_sorted() {
    Vec::new()
  } else {
    sort_indices_by_stage(additional_stages)
  };
  debug_assert!(
    additional_order
      .iter()
      .all(|&index| (index as usize) < additional_stages.len())
  );
  MergedTapIndicesByStage {
    base_stages,
    additional_stages,
    additional_order,
    base_index: 0,
    additional_cursor: 0,
  }
}

impl Iterator for MergedTapIndicesByStage<'_> {
  type Item = HookTapIndex;

  fn next(&mut self) -> Option<Self::Item> {
    let base_index = self.base_index as usize;
    let additional_cursor = self.additional_cursor as usize;
    debug_assert!(base_index <= self.base_stages.len());
    debug_assert!(additional_cursor <= self.additional_stages.len());
    if additional_cursor == self.additional_stages.len() {
      if base_index == self.base_stages.len() {
        return None;
      }
      let index = self.base_index;
      debug_assert!(index <= HookTapIndex::INDEX_MASK);
      self.base_index += 1;
      return Some(HookTapIndex::tap(index));
    }

    let additional_index = self
      .additional_order
      .get(additional_cursor)
      .copied()
      .unwrap_or(self.additional_cursor);
    if base_index < self.base_stages.len()
      && self.base_stages[base_index] <= self.additional_stages[additional_index as usize]
    {
      let index = self.base_index;
      debug_assert!(index <= HookTapIndex::INDEX_MASK);
      self.base_index += 1;
      Some(HookTapIndex::tap(index))
    } else {
      debug_assert!(self.additional_cursor <= HookTapIndex::INDEX_MASK);
      self.additional_cursor += 1;
      Some(HookTapIndex::intercept(additional_index))
    }
  }
}

#[async_trait]
pub trait Interceptor<H: Hook> {
  /// Checked on each invocation, before an async interceptor allocates its future.
  fn is_enabled(&self) -> bool {
    true
  }

  async fn call(&self, _hook: &H) -> Result<Vec<<H as Hook>::Tap>> {
    unreachable!("Interceptor::call should only used in async hook")
  }

  fn call_blocking(&self, _hook: &H) -> Result<Vec<<H as Hook>::Tap>> {
    unreachable!("Interceptor::call_blocking should only used in sync hook")
  }
}

pub trait Hook {
  type Tap;

  fn used_stages(&self) -> Vec<i32>;

  fn intercept(&mut self, interceptor: impl Interceptor<Self> + Send + Sync + 'static)
  where
    Self: Sized;
}

// pub trait Plugin<HookContainer> {
//   fn apply(&self, hook_container: &mut HookContainer);
// }

#[doc(hidden)]
pub mod __macro_helper {
  pub use async_trait::async_trait;
  pub use rspack_error::Result;
  pub use tracing;

  // Hooks in the same plugin and source module can share these constants.
  pub struct PluginSpanSite {
    pub plugin: &'static str,
    pub target: &'static str,
    pub file: &'static str,
  }

  impl PluginSpanSite {
    // Keep field construction out of each hook, including its async state machine.
    #[inline(never)]
    pub fn span(&'static self, name: &'static str, line: u32) -> tracing::Span {
      if !tracing::__private::active(tracing::Level::INFO) {
        return tracing::Span::none();
      }
      let metadata =
        tracing::Metadata::new(name, self.target, tracing::Level::INFO, self.file, line);
      tracing::__private::new_span_after_level_check(
        &metadata,
        &mut |visitor| {
          tracing::__rspack_tracing_fields!(
            perfetto.track_name = self.plugin,
            perfetto.process_name = "Plugin Analysis"
          )
          .record(visitor)
        },
        None,
      )
    }
  }

  // Keep these loops out of each hook's async state machine so identical
  // implementations for boxed taps can be merged across hooks.
  #[inline(never)]
  pub fn append_taps<T>(taps: &mut Vec<T>, additional: Vec<T>) {
    if taps.is_empty() {
      *taps = additional;
    } else {
      taps.extend(additional);
    }
  }

  #[inline(never)]
  pub fn collect_stages(stages: impl ExactSizeIterator<Item = i32>) -> Vec<i32> {
    stages.collect()
  }
}

pub use rspack_macros::{define_hook, plugin, plugin_hook};
