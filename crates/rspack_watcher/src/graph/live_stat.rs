use rspack_paths::InternedPath;

use super::{
  dir_node::DirNode,
  engine::WatcherEngine,
  types::{DirEvent, DirId, EntryStatOutcome, LiveStatFlags, PresentEntry},
};
use crate::scan::pipeline::EntryStatCompleted;

pub(crate) struct ActiveStat {
  nested_watching: bool,
  pub(super) pending: Option<LiveStatFlags>,
  // Keep the direct context removal in the same batch as its parent's entry removal.
  child_removal: Option<DirId>,
}

impl ActiveStat {
  pub(super) fn take_child_removal(&mut self) -> Option<DirEvent> {
    self
      .child_removal
      .take()
      .map(|dir| DirEvent::DirRemoved { dir })
  }
}

impl LiveStatFlags {
  fn merge(mut self, other: Option<Self>) -> Self {
    if let Some(other) = other {
      self.appeared |= other.appeared;
      self.explicit_remove |= other.explicit_remove;
      self.injected |= other.injected;
      self.suppress_dir_events &= other.suppress_dir_events;
    }
    self
  }
}

impl DirNode {
  pub(super) fn begin_live_stat(&mut self, path: &InternedPath, flags: LiveStatFlags) -> bool {
    if let Some(active) = self.active_stats.get_mut(path) {
      active.pending = Some(flags.merge(active.pending));
      return false;
    }
    self.active_stats.insert(
      path.clone(),
      ActiveStat {
        nested_watching: self.nested_watching,
        pending: None,
        child_removal: None,
      },
    );
    true
  }
}

impl WatcherEngine {
  pub(super) fn defer_child_removal(&mut self, path: &InternedPath, child: DirId) -> bool {
    let Some(stat) = DirNode::owner_path(path)
      .and_then(|owner| self.dir_by_path.get(&owner))
      .and_then(|id| self.dirs.get_mut(*id))
      .and_then(|parent| parent.active_stats.get_mut(path))
    else {
      return false;
    };
    stat.child_removal = Some(child);
    true
  }

  fn claim_child_removal(&mut self, completed: &EntryStatCompleted) -> Option<DirEvent> {
    if !completed.flags.explicit_remove
      || completed.flags.injected
      || !matches!(completed.outcome, EntryStatOutcome::Missing { .. })
    {
      return None;
    }
    // The parent may finish before the child's self-event, e.g. with async ignored.
    let id = *self.dir_by_path.get(&completed.entry_path)?;
    let child = self.dirs.get_mut(id)?;
    if child.exists && child.has_external_sub(&self.subs) {
      child.take_removal_notice()
    } else {
      None
    }
  }

  pub(super) fn finish_live_stat(&mut self, completed: &EntryStatCompleted) -> Option<ActiveStat> {
    let dw = self.dirs.get_mut(completed.dir_id)?;
    let mut active = dw.active_stats.remove(&completed.entry_path)?;
    let nesting_changed = active.nested_watching != dw.nested_watching;
    if let Some(notice) = active
      .take_child_removal()
      .or_else(|| self.claim_child_removal(completed))
    {
      self.dispatch_queue.push_back(notice);
    }
    // Only a context stat resolves symlink targets. A mode switch invalidates
    // that observation before it can mark the entry as updated during a scan.
    if self.follow_symlinks
      && nesting_changed
      && matches!(
        completed.outcome,
        EntryStatOutcome::Present(PresentEntry::Symlink { .. })
      )
    {
      self.request_live_entry_stat_with_flags(
        completed.dir_id,
        completed.entry_path.clone(),
        completed.flags.merge(active.pending),
      );
      return None;
    }
    Some(active)
  }
}
