use rspack_paths::InternedPath;

use super::{
  dir_node::DirNode,
  engine::WatcherEngine,
  types::{EntryStatOutcome, LiveStatFlags, PresentEntry},
};
use crate::scan::pipeline::EntryStatCompleted;

pub(crate) struct ActiveStat {
  nested_watching: bool,
  pub(crate) pending: Option<LiveStatFlags>,
}

impl LiveStatFlags {
  fn merge(mut self, other: Option<Self>) -> Self {
    if let Some(other) = other {
      let need_sweep = (other.explicit_remove && !other.skip_dir_sweep)
        || (self.explicit_remove && !self.skip_dir_sweep);
      self.appeared |= other.appeared;
      self.explicit_remove |= other.explicit_remove;
      self.injected |= other.injected;
      self.suppress_dir_events &= other.suppress_dir_events;
      if self.explicit_remove {
        self.skip_dir_sweep = !need_sweep;
      } else {
        self.skip_dir_sweep &= other.skip_dir_sweep;
      }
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
      },
    );
    true
  }
}

impl WatcherEngine {
  pub(super) fn finish_live_stat(&mut self, completed: &EntryStatCompleted) -> Option<ActiveStat> {
    let dw = self.dirs.get_mut(completed.dir_id)?;
    let active = dw.active_stats.remove(&completed.entry_path)?;
    // Only a context stat resolves symlink targets. A mode switch invalidates
    // that observation before it can mark the entry as updated during a scan.
    if self.follow_symlinks
      && active.nested_watching != dw.nested_watching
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
