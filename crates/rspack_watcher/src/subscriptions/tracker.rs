use rspack_paths::{InternedPathDashMap, InternedPathDashSet};

use crate::paths::TargetRef;

/// Reference-counted set of watched physical targets with per-batch added/removed deltas.
#[derive(Debug, Default)]
pub(super) struct SubscriptionTracker {
  pub(super) all: InternedPathDashSet,
  pub(super) added: InternedPathDashSet,
  pub(super) removed: InternedPathDashSet,
  counts: InternedPathDashMap<usize>,
}

impl SubscriptionTracker {
  pub(super) fn reset_deltas(&self) {
    self.added.clear();
    self.removed.clear();
  }

  pub(super) fn add_target(&self, target: TargetRef<'_>) -> bool {
    let path = target.as_interned();
    let became_one = {
      let mut count = self.counts.entry(path.clone()).or_insert(0);
      *count += 1;
      *count == 1
    };
    if became_one {
      self.all.insert(path.clone());
      if self.removed.remove(path).is_none() {
        self.added.insert(path.clone());
      }
    }
    became_one
  }

  pub(super) fn remove_target(&self, target: TargetRef<'_>) -> bool {
    let path = target.as_interned();
    let became_zero = match self.counts.entry(path.clone()) {
      dashmap::mapref::entry::Entry::Occupied(mut entry) => {
        if *entry.get() <= 1 {
          entry.remove();
          true
        } else {
          *entry.get_mut() -= 1;
          false
        }
      }
      dashmap::mapref::entry::Entry::Vacant(_) => false,
    };
    if became_zero {
      self.all.remove(path);
      if self.added.remove(path).is_none() {
        self.removed.insert(path.clone());
      }
    }
    became_zero
  }
}

/// Read-only view of watched targets consumed by `Analyzer::analyze`.
pub(crate) struct SubscriptionView<'a> {
  pub(super) files: &'a SubscriptionTracker,
  pub(super) directories: &'a SubscriptionTracker,
  pub(super) missing: &'a SubscriptionTracker,
  #[cfg_attr(
    all(
      not(test),
      not(feature = "testing"),
      any(target_os = "macos", target_os = "windows")
    ),
    allow(dead_code)
  )]
  pub(super) follow_symlinks: bool,
}

impl<'a> SubscriptionView<'a> {
  #[cfg_attr(
    all(
      not(test),
      not(feature = "testing"),
      any(target_os = "macos", target_os = "windows")
    ),
    allow(dead_code)
  )]
  pub fn follow_symlinks(&self) -> bool {
    self.follow_symlinks
  }

  pub fn files(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (&self.files.all, &self.files.added, &self.files.removed)
  }

  pub fn directories(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (
      &self.directories.all,
      &self.directories.added,
      &self.directories.removed,
    )
  }

  pub fn missing(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (
      &self.missing.all,
      &self.missing.added,
      &self.missing.removed,
    )
  }
}
