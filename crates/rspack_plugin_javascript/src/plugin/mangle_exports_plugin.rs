use std::borrow::Cow;

use itertools::Itertools;
use rayon::prelude::*;
use rspack_core::{
  BuildMetaExportsType, Compilation, CompilationOptimizeCodeGeneration, ExportInfo, ExportProvided,
  ExportsInfo, ExportsInfoArtifact, ExportsInfoData, Plugin, UsageState, UsedNameItem,
  build_module_graph::BuildModuleGraphArtifact, incremental::IncrementalPasses,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_ids::id_helpers::assign_deterministic_ids;
use rspack_intern::Atom;
use rspack_util::number_hash::get_number_hash_combined;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::utils::mangle_exports::{
  NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS, NUMBER_OF_IDENTIFIER_START_CHARS, number_to_identifier,
};

const IDENTIFIER_START_CHARS: &[u8; NUMBER_OF_IDENTIFIER_START_CHARS as usize] =
  b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_$";
const ALL_SINGLE_CHARS_MASK: u64 = (1u64 << NUMBER_OF_IDENTIFIER_START_CHARS) - 1;
const DETERMINISTIC_SINGLE_CHAR_PROBES_DENSE: u64 = 32;
const DETERMINISTIC_SINGLE_CHAR_PROBES_SPARSE: u64 = 4;

#[inline]
fn single_char_atom(slot: usize) -> Atom {
  debug_assert!(slot < IDENTIFIER_START_CHARS.len());
  let bytes = [IDENTIFIER_START_CHARS[slot]];
  // SAFETY: IDENTIFIER_START_CHARS only contains valid ASCII bytes.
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
  for export_info in exports_info.exports().values() {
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

#[derive(Debug)]
enum Manglable {
  CanNotMangle(Atom),
  CanMangleSingleCharOnly(Atom),
  CanMangle(Atom),
  AlreadyAssigned(Atom),
  Inlined,
}

#[derive(Debug)]
struct ExportInfoCache {
  id: ExportInfo,
  exports_info: Option<ExportsInfo>,
  can_mangle: Manglable,
}

struct PreparedMangleableExports<'a> {
  changes: Vec<(ExportInfo, UsedNameItem)>,
  nested_exports: Vec<ExportsInfo>,
  used_single_char_mask: u64,
  used_names: FxHashSet<Cow<'a, str>>,
  mangleable_exports: Vec<MangleableExport<'a>>,
}

struct MangleableExport<'a> {
  id: ExportInfo,
  name: &'a Atom,
  single_char_only: bool,
}

fn prepare_mangleable_exports<'a>(
  export_list: &'a [ExportInfoCache],
) -> PreparedMangleableExports<'a> {
  let mut changes = Vec::with_capacity(export_list.len());
  let mut nested_exports = vec![];
  let mut used_single_char_mask = 0u64;
  let mut used_names = FxHashSet::with_capacity_and_hasher(export_list.len(), Default::default());
  let mut mangleable_exports = Vec::with_capacity(export_list.len());

  for export_info in export_list {
    match &export_info.can_mangle {
      Manglable::CanNotMangle(name) => {
        changes.push((export_info.id.clone(), UsedNameItem::Str(name.clone())));
        if let Some(slot) = identifier_start_char_to_slot(name.as_str()) {
          used_single_char_mask |= 1u64 << slot;
        } else {
          used_names.insert(Cow::Borrowed(name.as_str()));
        }
      }
      Manglable::CanMangleSingleCharOnly(name) => {
        // Reserve the original 2-char name so multi-char fallback IDs cannot collide with it,
        // without occupying any 1-char slot.
        used_names.insert(Cow::Borrowed(name.as_str()));
        mangleable_exports.push(MangleableExport {
          id: export_info.id.clone(),
          name,
          single_char_only: true,
        });
      }
      Manglable::CanMangle(name) => {
        mangleable_exports.push(MangleableExport {
          id: export_info.id.clone(),
          name,
          single_char_only: false,
        });
      }
      Manglable::AlreadyAssigned(name) => {
        if let Some(slot) = identifier_start_char_to_slot(name.as_str()) {
          used_single_char_mask |= 1u64 << slot;
        } else {
          used_names.insert(Cow::Borrowed(name.as_str()));
        }
      }
      Manglable::Inlined => {}
    }

    if let Some(nested_exports_info) = export_info.exports_info {
      nested_exports.push(nested_exports_info);
    }
  }

  PreparedMangleableExports {
    changes,
    nested_exports,
    used_single_char_mask,
    used_names,
    mangleable_exports,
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

  let mg = build_module_graph_artifact.get_module_graph_mut();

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

  let mut exports_info_cache =
    FxHashMap::with_capacity_and_hasher(exports_info_artifact.len(), Default::default());

  while !q.is_empty() {
    let items = std::mem::take(&mut q);
    let batch = items
      .par_iter()
      .filter_map(|(exports_info, is_namespace)| {
        let deterministic = self.deterministic;
        let exports_info_data = exports_info.as_data(exports_info_artifact);
        let mangleable_state =
          get_mangleable_state(exports_info_data, deterministic, *is_namespace)?;

        Some((
          *exports_info,
          exports_info_data
            .exports()
            .values()
            .map(|export_info_data| {
              let can_mangle = if !export_info_data.has_used_name() {
                let name = export_info_data
                  .name()
                  .expect("the name of export_info inserted in exports_info can not be `None`")
                  .clone();
                let can_not_mangle = export_info_data.can_mangle() != Some(true)
                  || is_one_char_mangle_name(name.as_str())
                  || (deterministic && is_two_digit_number(name.as_str()))
                  || (mangleable_state.avoid_mangle_non_provided
                    && !matches!(export_info_data.provided(), Some(ExportProvided::Provided)));

                if can_not_mangle {
                  Manglable::CanNotMangle(name)
                } else if deterministic && is_two_char_safe_identifier(name.as_str()) {
                  Manglable::CanMangleSingleCharOnly(name)
                } else {
                  Manglable::CanMangle(name)
                }
              } else if let Some(UsedNameItem::Str(name)) = export_info_data.used_name() {
                Manglable::AlreadyAssigned(name.clone())
              } else {
                Manglable::Inlined
              };

              let nested_exports_info = if export_info_data.exports_info_owned() {
                let used = export_info_data.get_used(None);
                if used == UsageState::OnlyPropertiesUsed || used == UsageState::Unused {
                  export_info_data.exports_info()
                } else {
                  None
                }
              } else {
                None
              };

              ExportInfoCache {
                id: export_info_data.id(),
                exports_info: nested_exports_info,
                can_mangle,
              }
            })
            .collect_vec(),
        ))
      })
      .collect::<Vec<_>>();

    for (exports_info, export_list) in batch {
      q.extend(
        export_list
          .iter()
          .filter_map(|export_info_cache| export_info_cache.exports_info.map(|e| (e, false)))
          .filter(|(e, _)| !exports_info_cache.contains_key(e)),
      );
      exports_info_cache.insert(exports_info, export_list);
    }
  }

  let mut queue = mg
    .modules_keys()
    .map(|mid| exports_info_artifact.get_exports_info(mid))
    .collect_vec();

  while !queue.is_empty() {
    let tasks = std::mem::take(&mut queue);
    let batch = tasks
      .into_par_iter()
      .map(|exports_info| {
        mangle_exports_info(
          exports_info_artifact,
          self.deterministic,
          exports_info,
          &exports_info_cache,
        )
      })
      .collect::<Vec<_>>();

    let mut used_name_tasks = vec![];
    for (changes, nested_exports) in batch {
      used_name_tasks.extend(changes);
      queue.extend(nested_exports);
    }

    mg.batch_set_export_info_used_name(exports_info_artifact, used_name_tasks);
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

fn is_two_digit_number(name: &str) -> bool {
  let bytes = name.as_bytes();
  bytes.len() == 2 && (b'1'..=b'9').contains(&bytes[0]) && bytes[1].is_ascii_digit()
}

fn is_two_char_safe_identifier(name: &str) -> bool {
  let bytes = name.as_bytes();
  bytes.len() == 2
    && is_identifier_start(bytes[0])
    && is_identifier_continuation(bytes[1])
    && !matches!(name, "do" | "if" | "in")
}

/// Function to mangle exports information.
fn mangle_exports_info(
  exports_info_artifact: &ExportsInfoArtifact,
  deterministic: bool,
  exports_info: ExportsInfo,
  exports_info_cache: &FxHashMap<ExportsInfo, Vec<ExportInfoCache>>,
) -> (Vec<(ExportInfo, UsedNameItem)>, Vec<ExportsInfo>) {
  let Some(export_list) = exports_info_cache.get(&exports_info) else {
    return (vec![], vec![]);
  };

  let PreparedMangleableExports {
    mut changes,
    nested_exports,
    mut used_single_char_mask,
    mut used_names,
    mut mangleable_exports,
  } = prepare_mangleable_exports(export_list);

  if mangleable_exports.is_empty() {
    return (changes, nested_exports);
  }

  if deterministic {
    mangleable_exports.sort_unstable_by(|a, b| {
      a.single_char_only
        .cmp(&b.single_char_only)
        .then_with(|| compare_strings_numeric(a.name, b.name))
    });
    let single_char_range = NUMBER_OF_IDENTIFIER_START_CHARS as usize;
    let free_single_chars =
      single_char_range - (used_single_char_mask & ALL_SINGLE_CHARS_MASK).count_ones() as usize;
    let guarantee_single_char = mangleable_exports.len() * 2 <= free_single_chars;
    let max_probes = if guarantee_single_char {
      DETERMINISTIC_SINGLE_CHAR_PROBES_DENSE
    } else {
      DETERMINISTIC_SINGLE_CHAR_PROBES_SPARSE
    };

    let mut spilled_exports = Vec::new();

    for export in mangleable_exports {
      let mut assigned_slot = None;
      if (used_single_char_mask & ALL_SINGLE_CHARS_MASK) != ALL_SINGLE_CHARS_MASK {
        for salt in 0..max_probes {
          let probe_range = match salt {
            0 => 8,
            1 => 26,
            _ => single_char_range,
          };
          let slot = get_number_hash_combined(export.name.as_str(), salt, probe_range);
          if (used_single_char_mask & (1u64 << slot)) == 0 {
            assigned_slot = Some(slot);
            break;
          }
        }
        if assigned_slot.is_none() && guarantee_single_char {
          let start = get_number_hash_combined(export.name.as_str(), 0, single_char_range);
          for offset in 0..single_char_range {
            let slot = (start + offset) % single_char_range;
            if (used_single_char_mask & (1u64 << slot)) == 0 {
              assigned_slot = Some(slot);
              break;
            }
          }
        }
      }

      if let Some(slot) = assigned_slot {
        used_single_char_mask |= 1u64 << slot;
        changes.push((export.id, UsedNameItem::Str(single_char_atom(slot))));
      } else if export.single_char_only {
        changes.push((export.id, UsedNameItem::Str(export.name.clone())));
      } else {
        spilled_exports.push(export);
      }
    }

    if !spilled_exports.is_empty() {
      let used_names_len = used_names.len();
      let mut export_info_used_name =
        FxHashMap::with_capacity_and_hasher(spilled_exports.len(), Default::default());
      assign_deterministic_ids(
        spilled_exports,
        |e| e.name.as_str(),
        |a, b| compare_strings_numeric(a.name, b.name),
        |e, id| {
          if id < single_char_range {
            if (used_single_char_mask & (1u64 << id)) != 0 {
              return false;
            }
            used_single_char_mask |= 1u64 << id;
            export_info_used_name.insert(e.id.clone(), single_char_atom(id));
            true
          } else {
            let name = number_to_identifier(id as u32);
            if !used_names.insert(Cow::Owned(name.clone())) {
              false
            } else {
              export_info_used_name.insert(e.id.clone(), Atom::from(name));
              true
            }
          }
        },
        &[(NUMBER_OF_IDENTIFIER_START_CHARS * NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS) as usize],
        NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS as usize,
        used_names_len,
        0,
      );
      for (export_info, name) in export_info_used_name {
        changes.push((export_info, UsedNameItem::Str(name)));
      }
    }
  } else {
    let mut used_exports = Vec::new();
    let mut unused_exports = Vec::new();

    for export_info in mangleable_exports {
      let used = export_info.id.as_data(exports_info_artifact).get_used(None);
      if used == UsageState::Unused {
        unused_exports.push(export_info);
      } else {
        used_exports.push(export_info);
      }
    }

    used_exports.sort_unstable_by(|a, b| compare_strings_numeric(a.name, b.name));
    unused_exports.sort_unstable_by(|a, b| compare_strings_numeric(a.name, b.name));

    let single_char_range = NUMBER_OF_IDENTIFIER_START_CHARS;
    let mut i = 0u32;
    for list in [used_exports, unused_exports] {
      for export_info in list {
        let atom = loop {
          let cur = i;
          i += 1;
          if cur < single_char_range {
            if (used_single_char_mask & (1u64 << cur)) == 0 {
              break single_char_atom(cur as usize);
            }
          } else {
            let name = number_to_identifier(cur);
            if !used_names.contains(name.as_str()) {
              break Atom::from(name);
            }
          }
        };
        changes.push((export_info.id, UsedNameItem::Str(atom)));
      }
    }
  }
  (changes, nested_exports)
}
