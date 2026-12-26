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
  pub(crate) fn begin_live_stat(&mut self, path: &InternedPath, flags: LiveStatFlags) -> bool {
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
  pub(crate) fn request_live_entry_stat_with_flags(
    &mut self,
    dir_id: DirId,
    entry_path: InternedPath,
    flags: LiveStatFlags,
  ) {
    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return;
    };
    if !dw.begin_live_stat(&entry_path, flags) {
      return;
    }
    self.spawn_live_stat(dir_id, entry_path, flags);
  }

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
    // Only a context stat resolves symlink targets. Retry after a mode switch.
    let retry_symlink = self.follow_symlinks
      && nesting_changed
      && matches!(
        completed.outcome,
        EntryStatOutcome::Present(PresentEntry::Symlink { .. })
      );
    // A pending removal owns the child's notice unless this stat already saw it disappear.
    let retry = if retry_symlink {
      Some(completed.flags.merge(active.pending))
    } else if active.child_removal.is_some() && !completed.outcome.is_missing() {
      active.pending.filter(|flags| flags.explicit_remove)
    } else {
      None
    };
    if let Some(flags) = retry {
      active.pending = None;
      dw.active_stats.insert(
        completed.entry_path.clone(),
        ActiveStat {
          nested_watching: dw.nested_watching,
          pending: None,
          child_removal: active.child_removal.take(),
        },
      );
      self.spawn_live_stat(completed.dir_id, completed.entry_path.clone(), flags);
      // Explicit injections still deliver their own result unless the injection itself is retried.
      return (completed.flags.injected && !retry_symlink).then_some(active);
    }
    if let Some(notice) = active
      .take_child_removal()
      .or_else(|| self.claim_child_removal(completed))
    {
      self.dispatch_queue.push_back(notice);
    }
    Some(active)
  }
}
