use std::borrow::Cow;

use itertools::Itertools;
use rspack_intern::Atom;
use rspack_util::sort::SortExt;
use rustc_hash::FxHashMap as HashMap;
use smol_str::SmolStr;

use super::{ExportInfoData, ExportInfoTargetValue, ExportProvided, UsageState, UsedNameItem};
use crate::{CanInlineUse, DependencyId, RuntimeNames, RuntimeSpec};

impl ExportInfoData {
  /// Check whether `get_used_name` can return a name for this runtime.
  pub fn is_used_name_visible(&self, runtime: Option<&RuntimeSpec>) -> bool {
    if !self.has_use_in_runtime_info() {
      return true;
    }
    if let Some(usage) = self.global_used() {
      return usage != UsageState::Unused;
    }
    let Some(used_in_runtime) = self.used_in_runtime() else {
      return false;
    };
    // Unlike `is_used`, name lookup without a runtime accepts an existing empty map.
    runtime.is_none_or(|runtime| runtime.ids().any(|id| used_in_runtime.contains_key(&id)))
  }

  pub fn get_used_name(
    &self,
    fallback_name: Option<&Atom>,
    runtime: Option<&RuntimeSpec>,
  ) -> Option<UsedNameItem> {
    if !self.is_used_name_visible(runtime) {
      return None;
    }
    if let Some(used_name) = self.used_name() {
      return Some(used_name.clone());
    }
    if let Some(name) = self.name() {
      Some(UsedNameItem::Str(name.clone()))
    } else {
      fallback_name.map(|n| UsedNameItem::Str(n.clone()))
    }
  }

  pub fn is_used(&self, runtime: Option<&RuntimeSpec>) -> bool {
    if !self.has_use_in_runtime_info() {
      return true;
    }
    if let Some(global_used) = self.global_used() {
      return global_used != UsageState::Unused;
    }
    let Some(used_in_runtime) = self.used_in_runtime() else {
      return false;
    };
    let Some(runtime) = runtime else {
      return !used_in_runtime.is_empty();
    };

    runtime.ids().any(|id| used_in_runtime.contains_key(&id))
  }

  pub fn get_used(&self, runtime: Option<&RuntimeSpec>) -> UsageState {
    if !self.has_use_in_runtime_info() {
      return UsageState::NoInfo;
    }
    if let Some(global_used) = self.global_used() {
      return global_used;
    }
    if let Some(used_in_runtime) = self.used_in_runtime() {
      let mut max = UsageState::Unused;
      if let Some(runtime) = runtime {
        let used_len = used_in_runtime.len();
        // A single usage entry only needs a bitmap membership check.
        if used_len > 1 && runtime.len() <= used_len {
          for id in runtime.ids() {
            let Some(usage) = used_in_runtime.get(&id) else {
              continue;
            };
            if *usage == UsageState::Used {
              return UsageState::Used;
            }
            max = std::cmp::max(max, *usage);
          }
        } else {
          for (rt, usage) in used_in_runtime.iter() {
            if !runtime.contains_id(*rt) {
              continue;
            }
            if *usage == UsageState::Used {
              return UsageState::Used;
            }
            max = std::cmp::max(max, *usage);
          }
        }
      } else {
        for usage in used_in_runtime.values() {
          match usage {
            UsageState::Used => return UsageState::Used,
            _ => {
              max = std::cmp::max(max, *usage);
            }
          }
        }
      }
      max
    } else {
      UsageState::Unused
    }
  }

  pub fn get_provided_info(&self) -> &'static str {
    match self.provided() {
      Some(ExportProvided::NotProvided) => "not provided",
      Some(ExportProvided::Unknown) => "maybe provided (runtime-defined)",
      Some(ExportProvided::Provided) => "provided",
      None => "no provided info",
    }
  }

  pub fn get_rename_info(&self) -> Cow<'_, str> {
    match (self.used_name(), self.name()) {
      (Some(UsedNameItem::Inlined(inlined)), _) => {
        return format!("inlined to {}", inlined.render("")).into();
      }
      (Some(UsedNameItem::Str(used)), Some(name)) if used != name => {
        return format!("renamed to {used}").into();
      }
      (Some(UsedNameItem::Str(used)), None) => return format!("renamed to {used}").into(),
      _ => {}
    }

    match (self.can_mangle_provide(), self.can_mangle_use()) {
      (None, None) => "missing provision and use info prevents renaming",
      (None, Some(false)) => "usage prevents renaming (no provision info)",
      (None, Some(true)) => "missing provision info prevents renaming",

      (Some(true), None) => "missing usage info prevents renaming",
      (Some(true), Some(false)) => "usage prevents renaming",
      (Some(true), Some(true)) => "could be renamed",

      (Some(false), None) => "provision prevents renaming (no use info)",
      (Some(false), Some(false)) => "usage and provision prevents renaming",
      (Some(false), Some(true)) => "provision prevents renaming",
    }
    .into()
  }

  pub fn get_used_info(&self, runtime_names: &RuntimeNames) -> Cow<'_, str> {
    if let Some(global_used) = self.global_used() {
      return match global_used {
        UsageState::Unused => "unused".into(),
        UsageState::NoInfo => "no usage info".into(),
        UsageState::Unknown => "maybe used (runtime-defined)".into(),
        UsageState::Used => "used".into(),
        UsageState::OnlyPropertiesUsed => "only properties used".into(),
      };
    } else if let Some(used_in_runtime) = self.used_in_runtime() {
      let mut buckets: [Vec<SmolStr>; 5] = std::array::from_fn(|_| Vec::new());
      runtime_names.for_each_selected_name(
        used_in_runtime.iter().map(|(&id, &usage)| (id, usage)),
        |usage, name| buckets[usage as usize].push(name.clone()),
      );

      let mut specific_info = Vec::new();
      for used in [
        UsageState::Unused,
        UsageState::OnlyPropertiesUsed,
        UsageState::NoInfo,
        UsageState::Unknown,
        UsageState::Used,
      ] {
        let runtimes = &mut buckets[used as usize];
        if runtimes.is_empty() {
          continue;
        }
        runtimes.sort_introsort();
        specific_info.push(match used {
          UsageState::NoInfo => format!("no usage info in {}", runtimes.iter().join(", ")),
          UsageState::Unknown => format!(
            "maybe used in {} (runtime-defined)",
            runtimes.iter().join(", ")
          ),
          UsageState::Used => format!("used in {}", runtimes.iter().join(", ")),
          UsageState::OnlyPropertiesUsed => {
            format!("only properties used in {}", runtimes.iter().join(", "))
          }
          UsageState::Unused => {
            // https://github.com/webpack/webpack/blob/1f99ad6367f2b8a6ef17cce0e058f7a67fb7db18/lib/ExportsInfo.js#L1470-L1481
            unreachable!()
          }
        });
      }

      if !specific_info.is_empty() {
        return specific_info.join("; ").into();
      }
    }

    if self.has_use_in_runtime_info() {
      "unused".into()
    } else {
      "no usage info".into()
    }
  }

  pub fn is_reexport(&self) -> bool {
    !self.terminal_binding() && self.target_is_set() && !self.target().is_empty()
  }

  pub fn has_info(&self, base_info: &ExportInfoData, runtime: Option<&RuntimeSpec>) -> bool {
    self.used_name().is_some()
      || self.provided().is_some()
      || self.terminal_binding()
      || self.ns_access() != base_info.ns_access()
      || (self.get_used(runtime) != base_info.get_used(runtime))
  }

  pub fn can_mangle(&self) -> Option<bool> {
    match self.can_mangle_provide() {
      Some(true) => self.can_mangle_use(),
      Some(false) => Some(false),
      None => {
        if self.can_mangle_use() == Some(false) {
          Some(false)
        } else {
          None
        }
      }
    }
  }

  pub fn can_inline(&self) -> Option<bool> {
    match self.can_inline_provide() {
      Some(_) => self
        .can_inline_use()
        .map(|v| matches!(v, CanInlineUse::Yes)),
      None => None,
    }
  }

  pub fn has_used_name(&self) -> bool {
    self.used_name().is_some()
  }

  pub fn get_max_target(&self) -> Cow<'_, HashMap<Option<DependencyId>, ExportInfoTargetValue>> {
    if self.target().len() <= 1 {
      return Cow::Borrowed(self.target());
    }
    let mut max_priority = u8::MIN;
    let mut min_priority = u8::MAX;
    for value in self.target().values() {
      max_priority = max_priority.max(value.priority);
      min_priority = min_priority.min(value.priority);
    }
    if max_priority == min_priority {
      return Cow::Borrowed(self.target());
    }
    let mut map = HashMap::default();
    for (k, v) in self.target().iter() {
      if max_priority == v.priority {
        map.insert(*k, v.clone());
      }
    }
    Cow::Owned(map)
  }
}
