use std::borrow::Cow;

use itertools::Itertools;
use rayon::prelude::*;
use rspack_core::{
  BuildMetaExportsType, Compilation, CompilationOptimizeCodeGeneration, ExportInfoData,
  ExportProvided, ExportsInfo, ExportsInfoArtifact, ExportsInfoData, Plugin, UsageState,
  UsedNameItem, build_module_graph::BuildModuleGraphArtifact, incremental::IncrementalPasses,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_intern::Atom;
use rspack_util::number_hash::{get_number_hash_combined_from_state, get_number_hash_state};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use crate::utils::mangle_exports::{
  CONTINUATION_BASE, START_BASE, START_CHARS, number_to_identifier,
};

const ALL_SINGLE_CHARS_MASK: u64 = (1u64 << START_BASE) - 1;
const SINGLE_CHAR_SALT_LIMIT: u64 = 10;
const PROBES_PER_MULTI_CHAR_TIER: u64 = 8;

#[inline]
fn deterministic_tier_range_and_probes(tier: u32) -> (usize, Option<u64>) {
  if tier == 0 {
    return (START_BASE as usize, Some(SINGLE_CHAR_SALT_LIMIT));
  }
  let mut range = START_BASE as u64;
  for _ in 0..tier {
    range = range.saturating_mul(CONTINUATION_BASE as u64);
  }
  if range >= u32::MAX as u64 {
    (u32::MAX as usize, None)
  } else {
    (range as usize, Some(PROBES_PER_MULTI_CHAR_TIER))
  }
}

#[inline]
fn single_char_atom(slot: usize) -> Atom {
  debug_assert!(slot < START_CHARS.len());
  let bytes = [START_CHARS[slot]];
  // SAFETY: START_CHARS only contains valid ASCII bytes.
  let s = unsafe { std::str::from_utf8_unchecked(&bytes) };
  Atom::from(s)
}

#[inline]
fn identifier_start_char_to_slot(name: &str) -> Option<u32> {
  let [byte] = name.as_bytes() else {
    return None;
  };
  match *byte {
    b'a'..=b'z' => Some((*byte - b'a') as u32),
    b'A'..=b'Z' => Some(26 + (*byte - b'A') as u32),
    b'_' => Some(52),
    b'$' => Some(53),
    _ => None,
  }
}

struct MangleableState {
  avoid_mangle_non_provided: bool,
}

fn get_mangleable_state(
  exports_info: &ExportsInfoData,
  deterministic: bool,
  is_namespace: bool,
) -> Option<MangleableState> {
  if exports_info.other_exports_info().get_used(None) != UsageState::Unused {
    return None;
  }

  let mut has_mangleable_export = false;
  let mut avoid_mangle_non_provided = !is_namespace;
  let check_non_provided = deterministic && !avoid_mangle_non_provided;
  for export_info in exports_info.exports().values_unordered() {
    if export_info.can_mangle() == Some(true) {
      has_mangleable_export = true;
      if !check_non_provided || avoid_mangle_non_provided {
        break;
      }
    }
    if check_non_provided && !matches!(export_info.provided(), Some(ExportProvided::NotProvided)) {
      avoid_mangle_non_provided = true;
      if has_mangleable_export {
        break;
      }
    }
  }

  has_mangleable_export.then_some(MangleableState {
    avoid_mangle_non_provided,
  })
}

/// Struct to represent the mangle exports plugin.
#[plugin]
#[derive(Debug)]
pub struct MangleExportsPlugin {
  deterministic: bool,
}

impl MangleExportsPlugin {
  pub fn new(deterministic: bool) -> Self {
    Self::new_inner(deterministic)
  }
}

struct MangleableExport<'a> {
  name: &'a Atom,
  is_used: bool,
}

struct MangleExportsResult {
  exports_info: ExportsInfo,
  changes: SmallVec<[(Atom, Atom); 1]>,
  nested_exports: Option<Box<[ExportsInfo]>>,
}

fn init_used_names<'a>(reserved: &[&'a str], additional: usize) -> FxHashSet<Cow<'a, str>> {
  let mut used_names =
    FxHashSet::with_capacity_and_hasher(reserved.len() + additional, Default::default());
  for &name in reserved {
    used_names.insert(Cow::Borrowed(name));
  }
  used_names
}

fn apply_mangle_batch(
  exports_info_artifact: &mut ExportsInfoArtifact,
  batch: Vec<MangleExportsResult>,
) {
  for res in batch {
    if res.changes.is_empty() {
      continue;
    }
    let exports_info_data = res.exports_info.as_data_mut(exports_info_artifact);
    for (name, used_name) in res.changes {
      let export_info = if name == ExportInfoData::SIDE_EFFECTS_ONLY_NAME {
        exports_info_data.side_effects_only_info_mut()
      } else {
        exports_info_data
          .named_exports_mut(&name)
          .expect("should have named export")
      };
      export_info.set_used_name(UsedNameItem::Str(used_name));
    }
  }
}

#[plugin_hook(CompilationOptimizeCodeGeneration for MangleExportsPlugin)]
async fn optimize_code_generation(
  &self,
  compilation: &Compilation,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES,
    "MangleExportsPlugin (optimization.mangleExports = true)",
    "it requires calculating the export names of all the modules, which is a global effect",
  ) && let Some(diagnostic) = diagnostic
  {
    diagnostics.push(diagnostic);
  }

  let mg = build_module_graph_artifact.get_module_graph();

  let mut q = mg
    .modules()
    .map(|(mid, module)| {
      let is_namespace = matches!(
        module.build_meta().exports_type(),
        BuildMetaExportsType::Namespace
      );
      (exports_info_artifact.get_exports_info(mid), is_namespace)
    })
    .collect_vec();

  let mut visited = FxHashSet::default();
  let mut pending_batches: Vec<Vec<MangleExportsResult>> = Vec::new();

  while !q.is_empty() {
    let items = std::mem::take(&mut q);
    let batch = items
      .into_par_iter()
      .filter_map(|(exports_info, is_namespace)| {
        mangle_exports_info(
          exports_info_artifact,
          self.deterministic,
          exports_info,
          is_namespace,
        )
      })
      .collect::<Vec<_>>();

    if batch.iter().any(|res| res.nested_exports.is_some()) {
      if visited.is_empty() {
        visited.extend(batch.iter().map(|res| res.exports_info));
      }
      for res in &batch {
        if let Some(nested_exports) = &res.nested_exports {
          for &nested in nested_exports.iter() {
            if visited.insert(nested) {
              q.push((nested, false));
            }
          }
        }
      }
    }

    if q.is_empty() {
      for pending in pending_batches {
        apply_mangle_batch(exports_info_artifact, pending);
      }
      apply_mangle_batch(exports_info_artifact, batch);
      break;
    }
    pending_batches.push(batch);
  }

  Ok(())
}

impl Plugin for MangleExportsPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_code_generation
      .tap(optimize_code_generation::new(self));
    Ok(())
  }
}

/// Compare function for sorting exports by name.
fn compare_strings_numeric(a: &Atom, b: &Atom) -> std::cmp::Ordering {
  a.cmp(b)
}

fn is_identifier_start(byte: u8) -> bool {
  byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$')
}

fn is_identifier_continuation(byte: u8) -> bool {
  byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$')
}

fn is_one_char_mangle_name(name: &str) -> bool {
  let bytes = name.as_bytes();
  bytes.len() == 1 && is_identifier_continuation(bytes[0])
}

fn is_two_char_deterministic_mangle_name(name: &str) -> bool {
  let bytes = name.as_bytes();
  bytes.len() == 2
    && ((is_identifier_start(bytes[0]) && is_identifier_continuation(bytes[1]))
      || ((b'1'..=b'9').contains(&bytes[0]) && bytes[1].is_ascii_digit()))
}

/// Function to mangle exports information.
fn mangle_exports_info(
  exports_info_artifact: &ExportsInfoArtifact,
  deterministic: bool,
  exports_info: ExportsInfo,
  is_namespace: bool,
) -> Option<MangleExportsResult> {
  let exports_info_data = exports_info.as_data(exports_info_artifact);
  let mangleable_state = get_mangleable_state(exports_info_data, deterministic, is_namespace)?;

  let exports = exports_info_data.exports();
  let is_sorted = exports.is_unordered_sorted();
  let mut changes = SmallVec::<[(Atom, Atom); 1]>::new();
  let mut nested_exports = Vec::new();
  let mut used_single_char_mask = 0u64;
  let mut reserved_multi_char = SmallVec::<[&str; 4]>::new();
  let mut mangleable_exports = SmallVec::<[MangleableExport<'_>; 8]>::new();

  for export_info_data in exports.values_unordered() {
    if !export_info_data.has_used_name() {
      let name = export_info_data
        .name()
        .expect("the name of export_info inserted in exports_info can not be `None`");
      let can_not_mangle = export_info_data.can_mangle() != Some(true)
        || is_one_char_mangle_name(name.as_str())
        || (deterministic && is_two_char_deterministic_mangle_name(name.as_str()))
        || (mangleable_state.avoid_mangle_non_provided
          && !matches!(export_info_data.provided(), Some(ExportProvided::Provided)));

      if can_not_mangle {
        changes.push((name.clone(), name.clone()));
        if let Some(slot) = identifier_start_char_to_slot(name.as_str()) {
          used_single_char_mask |= 1u64 << slot;
        } else {
          reserved_multi_char.push(name.as_str());
        }
      } else {
        mangleable_exports.push(MangleableExport {
          name,
          is_used: !deterministic
            && if name == ExportInfoData::SIDE_EFFECTS_ONLY_NAME {
              exports_info_data.side_effects_only_info().get_used(None)
            } else {
              export_info_data.get_used(None)
            } != UsageState::Unused,
        });
      }
    } else if let Some(UsedNameItem::Str(name)) = export_info_data.used_name() {
      if let Some(slot) = identifier_start_char_to_slot(name.as_str()) {
        used_single_char_mask |= 1u64 << slot;
      } else {
        reserved_multi_char.push(name.as_str());
      }
    }

    if export_info_data.exports_info_owned() {
      let used = export_info_data.get_used(None);
      if (used == UsageState::OnlyPropertiesUsed || used == UsageState::Unused)
        && let Some(nested_exports_info) = export_info_data.exports_info()
      {
        nested_exports.push(nested_exports_info);
      }
    }
  }

  if !mangleable_exports.is_empty() {
    changes.reserve(mangleable_exports.len());
    let mut used_names = None;

    if deterministic {
      if !is_sorted {
        mangleable_exports.sort_unstable_by(|a, b| compare_strings_numeric(a.name, b.name));
      }
      debug_assert!(
        mangleable_exports.is_sorted_by(|a, b| compare_strings_numeric(a.name, b.name).is_le())
      );
      let single_char_range = START_BASE as usize;

      // At most `free_slots` exports can get a single-character name, so at least
      // `min_multi_char` names will be inserted into `used_names`.
      let free_slots = (ALL_SINGLE_CHARS_MASK & !used_single_char_mask).count_ones() as usize;
      let min_multi_char = mangleable_exports.len().saturating_sub(free_slots);
      for export in mangleable_exports {
        let (mut tier, mut salt) =
          if (used_single_char_mask & ALL_SINGLE_CHARS_MASK) == ALL_SINGLE_CHARS_MASK {
            (1u32, SINGLE_CHAR_SALT_LIMIT)
          } else {
            (0u32, 0u64)
          };
        let atom = 'assign: loop {
          let (probe_range, max_probes) = deterministic_tier_range_and_probes(tier);
          let hash_state = get_number_hash_state(export.name.as_str(), probe_range);
          let mut attempts = 0u64;
          while max_probes.is_none_or(|limit| attempts < limit) {
            let id = get_number_hash_combined_from_state(hash_state, salt);
            salt = salt.wrapping_add(1);
            attempts += 1;
            if id < single_char_range {
              if (used_single_char_mask & (1u64 << id)) == 0 {
                used_single_char_mask |= 1u64 << id;
                break 'assign single_char_atom(id);
              }
            } else {
              let used_names = used_names
                .get_or_insert_with(|| init_used_names(&reserved_multi_char, min_multi_char));
              let name = number_to_identifier(id as u32);
              if used_names.insert(Cow::Owned(name.as_str().to_owned())) {
                break 'assign Atom::from(name.as_str());
              }
            }
          }
          tier += 1;
        };
        changes.push((export.name.clone(), atom));
      }
    } else {
      let mut used_exports = SmallVec::<[&Atom; 8]>::new();
      let mut unused_exports = SmallVec::<[&Atom; 8]>::new();

      for export_info in mangleable_exports {
        if export_info.is_used {
          used_exports.push(export_info.name);
        } else {
          unused_exports.push(export_info.name);
        }
      }

      if !is_sorted {
        used_exports.sort_unstable_by(|a, b| compare_strings_numeric(a, b));
        unused_exports.sort_unstable_by(|a, b| compare_strings_numeric(a, b));
      }
      debug_assert!(used_exports.is_sorted_by(|a, b| compare_strings_numeric(a, b).is_le()));
      debug_assert!(unused_exports.is_sorted_by(|a, b| compare_strings_numeric(a, b).is_le()));

      let single_char_range = START_BASE;
      let mut i = 0u32;
      for list in [used_exports, unused_exports] {
        for export_name in list {
          let atom = loop {
            let cur = i;
            i += 1;
            if cur < single_char_range {
              if (used_single_char_mask & (1u64 << cur)) == 0 {
                break single_char_atom(cur as usize);
              }
            } else {
              let used_names =
                used_names.get_or_insert_with(|| init_used_names(&reserved_multi_char, 0));
              let name = number_to_identifier(cur);
              if !used_names.contains(name.as_str()) {
                break Atom::from(name.as_str());
              }
            }
          };
          changes.push((export_name.clone(), atom));
        }
      }
    }
  }

  if changes.is_empty() && nested_exports.is_empty() {
    None
  } else {
    Some(MangleExportsResult {
      exports_info,
      changes,
      nested_exports: (!nested_exports.is_empty()).then(|| nested_exports.into_boxed_slice()),
    })
  }
}
