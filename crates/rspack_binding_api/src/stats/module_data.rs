use napi::{
  Env, Error,
  bindgen_prelude::{Array, Float64Array, Result, ToNapiValue, Uint8Array, Uint32Array},
  sys::napi_value,
};
use napi_derive::napi;
use rspack_collections::{Identifier, IdentifierMap};
use rspack_core::{SourceType, StatsModule, StatsUsedExports};
use rustc_hash::FxHashMap;

use super::{AtomVecWrapper, ModuleSnapshot, compare_module_sizes, with_stats_handle_scope};

/// Module lists for one stats compilation, stored in contiguous module rows.
/// A `module_row` identifies one list entry. Its `snapshot_index` addresses
/// `JsStatsCompilation::modules`, where several rows can share a snapshot.
///
/// - Compilation modules use list ID 1.
/// - Chunk modules use the chunk's `module_list_id`.
/// - Nested modules use `nested_module_list_ids[parent_module_row]`.
///
/// A nonzero list ID `id` selects the half-open row range
/// `module_row_offsets[id - 1]..module_row_offsets[id]`. The top-level module
/// count is `module_row_offsets[1]` (zero when only chunk modules are requested).
///
/// ```text
///                        | compilation | chunk | nested
/// list ID                |      1      |   2   |   3
/// module_row             |     0 1     |  2 3  |   4
/// snapshot_index         |     0 1     |  1 2  |   0
///
/// modules                 = [A, B, C]
/// module_row_offsets      = [0, 2, 4, 5]
/// snapshot_indices        = [1, 2, 0]       (module rows 2..5)
/// nested_module_list_ids  = [0, 0, 0, 3, 0] (C owns the nested list)
/// ```
///
/// With `chunk.module_list_id = Some(2)`, the chunk covers
/// `module_row_offsets[1]..module_row_offsets[2]`, or `2..4`.
/// Module row 3 resolves to C via `snapshot_indices[3 - 2] = 2`.
/// C's nested list ID is `nested_module_list_ids[3] = 3`, which covers `4..5`.
#[napi(object, object_from_js = false)]
pub struct JsStatsModuleData {
  /// For a top-level entry, `snapshot_index = module_row`. For a chunk or
  /// nested entry, read `snapshot_indices[module_row - top_level_module_count]`.
  pub snapshot_indices: Uint32Array,
  /// Module row boundaries for each list. List ID 0 means no list.
  pub module_row_offsets: Uint32Array,
  /// Dependency status indexed by module row (0 absent, 1 false, 2 true).
  pub dependent: Option<Uint8Array>,
  /// Used exports indexed by snapshot index. Codes 0, 1, 2, and 3 mean
  /// absent, null, false, and true. Other codes select `export_lists[code - 4]`.
  pub used_exports: Option<Uint32Array>,
  /// Export name arrays referenced by `used_exports`.
  #[napi(ts_type = "Array<Array<string>>")]
  pub export_lists: Option<napi_value>,
  /// Nested list IDs indexed by the parent module row. Zero means no nested list.
  pub nested_module_list_ids: Option<Uint32Array>,
  pub sizes: Option<JsStatsModuleSizes>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleSizes {
  pub totals: Float64Array,
  /// Each snapshot owns a pair of start and length.
  pub ranges: Uint32Array,
  pub source_types: Vec<String>,
  pub source_type_ids: Uint32Array,
  pub source_sizes: Float64Array,
}

struct ModuleSizes {
  totals: Vec<f64>,
  ranges: Vec<u32>,
  source_type_ids: Vec<u32>,
  source_sizes: Vec<f64>,
  source_type_index: FxHashMap<SourceType, u32>,
  source_types: Vec<String>,
}

impl ModuleSizes {
  fn new(snapshots: usize) -> Self {
    Self {
      totals: vec![0.; snapshots],
      ranges: vec![0; snapshots * 2],
      source_type_ids: Vec::with_capacity(snapshots),
      source_sizes: Vec::with_capacity(snapshots),
      source_type_index: FxHashMap::default(),
      source_types: Vec::new(),
    }
  }

  fn write(&mut self, snapshot_index: usize, module: &mut StatsModule<'_>) -> Result<()> {
    let start = index(self.source_sizes.len())?;
    let len = index(module.sizes.len())?;
    add_index(start, len)?;
    module.sizes.sort_by(compare_module_sizes);
    for source in module.sizes.drain(..) {
      let id = *self
        .source_type_index
        .entry(source.source_type)
        .or_insert_with(|| {
          let id = self.source_types.len() as u32;
          self
            .source_types
            .push(source.source_type.as_str().to_owned());
          id
        });
      self.source_type_ids.push(id);
      self.source_sizes.push(source.size);
    }
    if snapshot_index == self.totals.len() {
      self.totals.push(module.size);
      self.ranges.extend([start, len]);
    } else {
      self.totals[snapshot_index] = module.size;
      self.ranges[2 * snapshot_index..2 * snapshot_index + 2].copy_from_slice(&[start, len]);
    }
    Ok(())
  }

  fn finish(self) -> JsStatsModuleSizes {
    JsStatsModuleSizes {
      totals: Float64Array::new(self.totals),
      ranges: Uint32Array::new(self.ranges),
      source_types: self.source_types,
      source_type_ids: Uint32Array::new(self.source_type_ids),
      source_sizes: Float64Array::new(self.source_sizes),
    }
  }
}

pub(super) struct ModuleTable<'env> {
  env: &'env Env,
  modules: Array<'env>,
  top_initialized: Vec<bool>,
  snapshot_index_by_identifier: IdentifierMap<u32>,
  snapshot_indices: Vec<u32>,
  module_row_offsets: Vec<u32>,
  dependent: Vec<u8>,
  used_exports: Option<Vec<u32>>,
  export_lists: Vec<AtomVecWrapper>,
  nested_module_list_ids: Option<Vec<u32>>,
  sizes: Option<ModuleSizes>,
}

fn index(value: usize) -> Result<u32> {
  u32::try_from(value).map_err(|_| Error::from_reason("Stats module table exceeds the u32 range"))
}

fn add_index(left: u32, right: u32) -> Result<u32> {
  left
    .checked_add(right)
    .ok_or_else(|| Error::from_reason("Stats module table exceeds the u32 range"))
}

fn snapshot_key(stats: &StatsModule<'_>) -> Option<Identifier> {
  // Execution uses a separate graph, and runtime instances can have different
  // sizes and chunks even when their descriptor identifiers are equal.
  if stats.build_time_executed || stats.module_type.as_str() == "runtime" {
    None
  } else {
    stats.identifier
  }
}

impl<'env> ModuleTable<'env> {
  pub(super) fn new(
    env: &'env Env,
    top_modules: Vec<StatsModule<'_>>,
    used_exports: bool,
    nested_modules: bool,
    pack_module_sizes: bool,
  ) -> Result<Self> {
    let top_level_module_count = index(top_modules.len())?;
    let mut table = Self {
      env,
      modules: env.create_array(top_level_module_count)?,
      top_initialized: vec![false; top_modules.len()],
      snapshot_index_by_identifier: IdentifierMap::default(),
      snapshot_indices: Vec::new(),
      module_row_offsets: vec![0, top_level_module_count],
      dependent: vec![0; top_modules.len()],
      used_exports: used_exports.then(|| vec![0; top_modules.len()]),
      export_lists: Vec::new(),
      nested_module_list_ids: nested_modules.then(|| vec![0; top_modules.len()]),
      sizes: pack_module_sizes.then(|| ModuleSizes::new(top_modules.len())),
    };
    for (module_row, module) in top_modules.iter().enumerate() {
      if let Some(key) = snapshot_key(module) {
        table
          .snapshot_index_by_identifier
          .insert(key, index(module_row)?);
      }
    }
    table.write_list(1, top_modules)?;
    Ok(table)
  }

  fn top_level_module_count(&self) -> u32 {
    self.module_row_offsets[1]
  }

  fn resize_module_rows(&mut self, end_module_row: u32) {
    self
      .snapshot_indices
      .resize((end_module_row - self.top_level_module_count()) as usize, 0);
    self.dependent.resize(end_module_row as usize, 0);
    if let Some(nested) = &mut self.nested_module_list_ids {
      nested.resize(end_module_row as usize, 0);
    }
  }

  pub(super) fn reserve_list(&mut self, len: usize) -> Result<u32> {
    let list_id = index(self.module_row_offsets.len())?;
    let end_module_row = add_index(
      *self
        .module_row_offsets
        .last()
        .expect("top list is reserved"),
      index(len)?,
    )?;
    self.module_row_offsets.push(end_module_row);
    self.resize_module_rows(end_module_row);
    Ok(list_id)
  }

  pub(super) fn write_list(&mut self, list_id: u32, modules: Vec<StatsModule<'_>>) -> Result<()> {
    let first_module_row = self.module_row_offsets[list_id as usize - 1];
    for (list_offset, module) in modules.into_iter().enumerate() {
      self.write_module_row(first_module_row + index(list_offset)?, module)?;
    }
    Ok(())
  }

  fn write_module_row(&mut self, module_row: u32, mut module: StatsModule<'_>) -> Result<()> {
    self.dependent[module_row as usize] = module.dependent.map_or(0, |value| 1 + u8::from(value));
    let children = module.modules.take();
    let top_level_module_count = self.top_level_module_count();
    let next_snapshot_index = self.modules.len();
    let snapshot_index = if module_row < top_level_module_count {
      module_row
    } else {
      let snapshot_index = snapshot_key(&module).map_or(next_snapshot_index, |key| {
        *self
          .snapshot_index_by_identifier
          .entry(key)
          .or_insert(next_snapshot_index)
      });
      self.snapshot_indices[(module_row - top_level_module_count) as usize] = snapshot_index;
      snapshot_index
    };

    // A nested occurrence can precede its reserved top-level slot. Convert
    // the snapshot at the first visit to preserve descriptor registration order.
    if snapshot_index < top_level_module_count {
      if !self.top_initialized[snapshot_index as usize] {
        self.write_snapshot(snapshot_index, module)?;
        self.top_initialized[snapshot_index as usize] = true;
      }
    } else if snapshot_index == next_snapshot_index {
      add_index(next_snapshot_index, 1)?;
      self.write_snapshot(snapshot_index, module)?;
    }

    if let Some(children) = children {
      let list_id = self.reserve_list(children.len())?;
      self
        .nested_module_list_ids
        .as_mut()
        .expect("nested module lists require the nestedModules option")[module_row as usize] =
        list_id;
      self.write_list(list_id, children)?;
    }
    Ok(())
  }

  fn write_snapshot(&mut self, snapshot_index: u32, mut module: StatsModule<'_>) -> Result<()> {
    let top_level_module_count = self.top_level_module_count();
    if let Some(used_exports) = &mut self.used_exports {
      let code = match module.used_exports.take() {
        None => 0,
        Some(StatsUsedExports::Null) => 1,
        Some(StatsUsedExports::Bool(false)) => 2,
        Some(StatsUsedExports::Bool(true)) => 3,
        Some(StatsUsedExports::Vec(names)) => {
          let code = add_index(index(self.export_lists.len())?, 4)?;
          self.export_lists.push(AtomVecWrapper::new(names));
          code
        }
      };
      if snapshot_index < top_level_module_count {
        used_exports[snapshot_index as usize] = code;
      } else {
        used_exports.push(code);
      }
    }
    let inline_sizes = self.sizes.is_none();
    if let Some(sizes) = &mut self.sizes {
      sizes.write(snapshot_index as usize, &mut module)?;
    }
    with_stats_handle_scope(self.env.raw(), || {
      self.modules.set(
        snapshot_index,
        ModuleSnapshot::from_stats(module, inline_sizes),
      )
    })
  }

  pub(super) fn finish(self) -> Result<(napi_value, JsStatsModuleData)> {
    let env = self.env.raw();
    let modules = unsafe { ToNapiValue::to_napi_value(env, self.modules)? };
    let export_lists = if self.export_lists.is_empty() {
      None
    } else {
      let mut array = self.env.create_array(index(self.export_lists.len())?)?;
      for (index, names) in self.export_lists.into_iter().enumerate() {
        with_stats_handle_scope(env, || array.set(index as u32, names))?;
      }
      Some(unsafe { ToNapiValue::to_napi_value(env, array)? })
    };
    Ok((
      modules,
      JsStatsModuleData {
        snapshot_indices: Uint32Array::new(self.snapshot_indices),
        module_row_offsets: Uint32Array::new(self.module_row_offsets),
        dependent: self
          .dependent
          .iter()
          .any(|code| *code != 0)
          .then(|| Uint8Array::new(self.dependent)),
        used_exports: self
          .used_exports
          .filter(|codes| codes.iter().any(|code| *code != 0))
          .map(Uint32Array::new),
        export_lists,
        nested_module_list_ids: self
          .nested_module_list_ids
          .filter(|ids| ids.iter().any(|id| *id != 0))
          .map(Uint32Array::new),
        sizes: self.sizes.map(ModuleSizes::finish),
      },
    ))
  }
}
