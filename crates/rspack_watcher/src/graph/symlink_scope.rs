use rspack_paths::{InternedPath, InternedPathMap};

use super::types::DirId;

pub(crate) enum ClaimOutcome {
  Claimed,
  Waiting,
}

#[derive(Default)]
struct TargetClaim {
  owner: Option<(DirId, InternedPath)>,
  waiting: Vec<(DirId, InternedPath)>,
}

/// Tracks which symlink owns each followed external directory target within a
/// context tree, matching Watchpack's `SymlinkScope` deduplication and handover.
#[derive(Default)]
pub(crate) struct SymlinkScope {
  pub(crate) refs: usize,
  targets: InternedPathMap<TargetClaim>,
}

impl SymlinkScope {
  pub(crate) fn claim_target(
    &mut self,
    parent_dir: DirId,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    self.targets.retain(|target, claim| {
      if target != real_path {
        claim
          .waiting
          .retain(|(d, p)| !(*d == parent_dir && p == entry_path));
      }
      claim.owner.is_some() || !claim.waiting.is_empty()
    });
    let claim = self.targets.entry(real_path.clone()).or_default();
    if let Some((owner_dir, owner_entry)) = &claim.owner
      && (*owner_dir != parent_dir || owner_entry != entry_path)
    {
      if !claim
        .waiting
        .iter()
        .any(|(d, p)| *d == parent_dir && p == entry_path)
      {
        claim.waiting.push((parent_dir, entry_path.clone()));
      }
      return ClaimOutcome::Waiting;
    }

    claim
      .waiting
      .retain(|(d, p)| !(*d == parent_dir && p == entry_path));
    claim.owner = Some((parent_dir, entry_path.clone()));
    ClaimOutcome::Claimed
  }

  pub(crate) fn release_target(
    &mut self,
    real_path: &InternedPath,
    parent_dir: DirId,
    entry_path: &InternedPath,
  ) -> bool {
    let Some(claim) = self.targets.get_mut(real_path) else {
      return false;
    };
    let owned_by_caller = claim
      .owner
      .as_ref()
      .is_some_and(|(d, p)| *d == parent_dir && p == entry_path);
    if !owned_by_caller {
      return false;
    }
    claim.owner = None;
    if claim.waiting.is_empty() {
      self.targets.remove(real_path);
    }
    true
  }

  pub(crate) fn pop_waiting(&mut self, real_path: &InternedPath) -> Option<(DirId, InternedPath)> {
    let claim = self.targets.get_mut(real_path)?;
    if claim.waiting.is_empty() {
      if claim.owner.is_none() {
        self.targets.remove(real_path);
      }
      return None;
    }
    let next = claim.waiting.remove(0);
    if claim.owner.is_none() && claim.waiting.is_empty() {
      self.targets.remove(real_path);
    }
    Some(next)
  }

  pub(crate) fn has_owner(&self, real_path: &InternedPath) -> bool {
    self
      .targets
      .get(real_path)
      .is_some_and(|claim| claim.owner.is_some())
  }

  pub(crate) fn forget_waiting(&mut self, dir: DirId, entry_path: Option<&InternedPath>) {
    self.targets.retain(|_, claim| {
      claim
        .waiting
        .retain(|(d, p)| !(*d == dir && entry_path.is_none_or(|entry| p == entry)));
      claim.owner.is_some() || !claim.waiting.is_empty()
    });
  }
}

/// Returns `true` when `candidate_ancestor` is equal to or an ancestor of `descendant`.
pub(crate) fn is_same_or_ancestor(
  candidate_ancestor: &InternedPath,
  descendant: &InternedPath,
) -> bool {
  descendant
    .as_path()
    .starts_with(candidate_ancestor.as_path())
}
