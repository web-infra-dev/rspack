use napi::{
  Env, Error,
  bindgen_prelude::{Array, Result, ToNapiValue, Uint8Array, Uint32Array},
  sys::napi_value,
};
use napi_derive::napi;
use rspack_collections::{Identifier, IdentifierMap, IdentifierSet};
use rspack_core::{
  ExtendedStatsOptions, StatsModule, StatsModuleOptimizationDetails, StatsModuleReference,
  StatsUsedExports,
};

use super::{
  JsAtomVec, ModuleSnapshot, ModuleSnapshotRegistry,
  reason_data::{PackedReasons, ReasonIndices, reason_indices},
};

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
  /// Reason view IDs indexed by module row. Zero means an empty reason list.
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub reason_view_ids: Option<ReasonIndices>,
  /// Used exports indexed by snapshot index. Codes 0, 1, 2, and 3 mean
  /// absent, null, false, and true. Other codes select `export_lists[code - 4]`.
  pub used_exports: Option<Uint32Array>,
  /// Export name arrays referenced by `used_exports`.
  #[napi(ts_type = "Array<Array<string>>")]
  pub export_lists: Option<napi_value>,
  /// Nested list IDs indexed by the parent module row. Zero means no nested list.
  pub nested_module_list_ids: Option<Uint32Array>,
}

pub(super) struct ModuleTable<'env, 'a> {
  env: &'env Env,
  include_issuer_id: bool,
  modules: Array<'env>,
  top_initialized: Vec<bool>,
  duplicate_top_level_identifiers: IdentifierSet,
  snapshot_index_by_identifier: IdentifierMap<u32>,
  snapshot_indices: Vec<u32>,
  module_row_offsets: Vec<u32>,
  dependent: Vec<u8>,
  reason_view_ids: Option<Vec<u32>>,
  used_exports: Option<Vec<u32>>,
  export_lists: Vec<JsAtomVec>,
  shared_optimization_details: IdentifierMap<StatsModuleOptimizationDetails<'a>>,
  nested_module_list_ids: Option<Vec<u32>>,
}

fn index(value: usize) -> Result<u32> {
  u32::try_from(value).map_err(|_| Error::from_reason("Stats module table exceeds the u32 range"))
}

fn add_index(left: u32, right: u32) -> Result<u32> {
  left
    .checked_add(right)
    .ok_or_else(|| Error::from_reason("Stats module table exceeds the u32 range"))
}

// The deferred path runs only when at least one optimization field is
// requested. Runtime modules supply eager values for those fields, even if a
// custom RuntimeModule reports a type other than "runtime".
fn deferred_optimization_identifier(module: &StatsModule<'_>) -> Option<Identifier> {
  if module.provided_exports.is_none()
    && module.used_exports.is_none()
    && module.optimization_bailout.is_none()
  {
    module.shared_snapshot_identifier()
  } else {
    None
  }
}

pub(super) fn collect_shared_module_identifiers(
  modules: &[StatsModule<'_>],
  identifiers: &mut IdentifierSet,
) {
  for module in modules {
    if let Some(identifier) = deferred_optimization_identifier(module) {
      identifiers.insert(identifier);
    }
    if let Some(children) = &module.modules {
      collect_shared_module_identifiers(children, identifiers);
    }
  }
}

impl<'env, 'a> ModuleTable<'env, 'a> {
  pub(super) fn new(
    env: &'env Env,
    top_modules: Vec<StatsModule<'a>>,
    shared_optimization_details: IdentifierMap<StatsModuleOptimizationDetails<'a>>,
    options: &ExtendedStatsOptions,
    reasons: Option<&mut PackedReasons<'a>>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<Self> {
    let top_level_module_count = index(top_modules.len())?;
    let mut table = Self {
      env,
      include_issuer_id: options.ids,
      modules: env.create_array(top_level_module_count)?,
      top_initialized: vec![false; top_modules.len()],
      duplicate_top_level_identifiers: IdentifierSet::default(),
      snapshot_index_by_identifier: IdentifierMap::default(),
      snapshot_indices: Vec::new(),
      module_row_offsets: vec![0, top_level_module_count],
      dependent: vec![0; top_modules.len()],
      reason_view_ids: reasons.is_some().then(|| vec![0; top_modules.len()]),
      used_exports: options.used_exports.then(|| vec![0; top_modules.len()]),
      export_lists: Vec::new(),
      shared_optimization_details,
      nested_module_list_ids: options.nested_modules.then(|| vec![0; top_modules.len()]),
    };
    for (module_row, module) in top_modules.iter().enumerate() {
      if let Some(key) = module.shared_snapshot_identifier()
        && table
          .snapshot_index_by_identifier
          .insert(key, index(module_row)?)
          .is_some()
      {
        table.duplicate_top_level_identifiers.insert(key);
      }
    }
    table.write_list(1, top_modules, reasons, snapshots)?;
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
    if let Some(ids) = &mut self.reason_view_ids {
      ids.resize(end_module_row as usize, 0);
    }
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

  pub(super) fn write_list(
    &mut self,
    list_id: u32,
    modules: Vec<StatsModule<'a>>,
    mut reasons: Option<&mut PackedReasons<'a>>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<()> {
    let first_module_row = self.module_row_offsets[list_id as usize - 1];
    for (list_offset, module) in modules.into_iter().enumerate() {
      self.write_module_row(
        first_module_row + index(list_offset)?,
        module,
        reasons.as_deref_mut(),
        snapshots,
      )?;
    }
    Ok(())
  }

  fn write_module_row(
    &mut self,
    module_row: u32,
    mut module: StatsModule<'a>,
    mut reasons: Option<&mut PackedReasons<'a>>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<()> {
    self.dependent[module_row as usize] = module.dependent.map_or(0, |value| 1 + u8::from(value));
    let reason_modules = if let Some(reasons) = &mut reasons {
      let (view, modules) = reasons.next_module();
      self
        .reason_view_ids
        .as_mut()
        .expect("reason view column is enabled")[module_row as usize] = view;
      modules
    } else {
      Vec::new()
    };
    let children = module.modules.take();
    let top_level_module_count = self.top_level_module_count();
    let next_snapshot_index = self.modules.len();
    let snapshot_index = if module_row < top_level_module_count {
      module_row
    } else {
      let snapshot_index = module
        .shared_snapshot_identifier()
        .map_or(next_snapshot_index, |key| {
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
        self.write_snapshot(snapshot_index, module, reason_modules, snapshots)?;
        self.top_initialized[snapshot_index as usize] = true;
      } else {
        snapshots.seed(reason_modules);
      }
    } else if snapshot_index == next_snapshot_index {
      add_index(next_snapshot_index, 1)?;
      self.write_snapshot(snapshot_index, module, reason_modules, snapshots)?;
    } else {
      snapshots.seed(reason_modules);
    }

    if let Some(children) = children {
      let list_id = self.reserve_list(children.len())?;
      self
        .nested_module_list_ids
        .as_mut()
        .expect("nested module lists require the nestedModules option")[module_row as usize] =
        list_id;
      self.write_list(list_id, children, reasons, snapshots)?;
    }
    Ok(())
  }

  fn write_snapshot(
    &mut self,
    snapshot_index: u32,
    mut module: StatsModule<'a>,
    reason_modules: Vec<StatsModuleReference<'a>>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<()> {
    if !self.shared_optimization_details.is_empty()
      && let Some(identifier) = deferred_optimization_identifier(&module)
    {
      // Top-level rows reserve their own snapshots, even if a custom
      // runtime module and a normal module report the same identifier.
      let details = if self.duplicate_top_level_identifiers.contains(&identifier) {
        self.shared_optimization_details.get(&identifier).cloned()
      } else {
        self.shared_optimization_details.remove(&identifier)
      };
      if let Some(details) = details {
        details.apply_to(&mut module);
      }
    }

    let top_level_module_count = self.top_level_module_count();
    if let Some(used_exports) = &mut self.used_exports {
      let code = match module.used_exports.take() {
        None => 0,
        Some(StatsUsedExports::Null) => 1,
        Some(StatsUsedExports::Bool(false)) => 2,
        Some(StatsUsedExports::Bool(true)) => 3,
        Some(StatsUsedExports::Vec(names)) => {
          let code = add_index(index(self.export_lists.len())?, 4)?;
          self.export_lists.push(JsAtomVec::new(names));
          code
        }
      };
      if snapshot_index < top_level_module_count {
        used_exports[snapshot_index as usize] = code;
      } else {
        used_exports.push(code);
      }
    }
    let issuer_path = module.issuer_path.take();
    let object = snapshots.for_module(module.identifier, module.name.take(), module.id.take())?;
    let mut snapshot = ModuleSnapshot::from_stats(module);

    // Keep the same first-use order for module, reason and issuer identities.
    snapshots.seed(reason_modules);
    if let Some(issuer_path) = issuer_path {
      let mut path = Vec::with_capacity(issuer_path.len());
      if let Some((issuer, ancestors)) = issuer_path.split_last() {
        // Register the immediate issuer first. Its ID is gated by stats.ids.
        let issuer = snapshots.reference(issuer.identifier, || {
          let id = if self.include_issuer_id {
            issuer.id.clone()
          } else {
            None
          };
          (issuer.name.clone(), id)
        })?;
        for ancestor in ancestors {
          path.push(snapshots.reference(ancestor.identifier, || {
            (ancestor.name.clone(), ancestor.id.clone())
          })?);
        }
        path.push(issuer);
        snapshot.issuer = Some(issuer);
      }
      snapshot.issuer_path = Some(path);
    }

    self.env.run_in_scope(|| {
      snapshot.update(self.env.raw(), object)?;
      self.modules.set(snapshot_index, object)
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
        self.env.run_in_scope(|| array.set(index as u32, names))?;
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
        reason_view_ids: self.reason_view_ids.map(reason_indices),
        used_exports: self
          .used_exports
          .filter(|codes| codes.iter().any(|code| *code != 0))
          .map(Uint32Array::new),
        export_lists,
        nested_module_list_ids: self
          .nested_module_list_ids
          .filter(|ids| ids.iter().any(|id| *id != 0))
          .map(Uint32Array::new),
      },
    ))
  }
}
