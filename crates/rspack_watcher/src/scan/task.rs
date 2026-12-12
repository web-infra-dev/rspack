use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  ScanAncestry, SingleScanOutput,
  directory::{DirectoryScanOutcome, scan_watched_directory},
  on_scan_finished,
};
use crate::{
  directory_watcher::{DirectoryWatcher, ScanMode},
  watcher_manager::WatcherManager,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScanControl {
  Continue,
  Restart,
  Stop,
}

pub(super) struct ScanRoundConfig {
  pub(super) initial: bool,
  pub(super) nested_watching: bool,
  pub(super) watched_paths: InternedPathSet,
}

/// Exclusive single-directory scan task that owns lease acquisition, coalesced
/// re-scan scheduling, generation validation, and abort cleanup.
pub(super) struct ScanTask<'a> {
  manager: &'a Arc<WatcherManager>,
  norm: InternedPath,
  scan_id: u64,
  initial: bool,
  active: bool,
}

impl<'a> ScanTask<'a> {
  pub(super) fn request(
    manager: &'a Arc<WatcherManager>,
    norm: InternedPath,
    initial: bool,
  ) -> Option<Self> {
    if manager.is_closed() {
      return None;
    }
    let mut dw = manager.directories.get_mut(&norm)?;
    if dw.scan().is_scanning() {
      dw.scan_mut().request_again(ScanMode::from_initial(initial));
      return None;
    }
    let scan_id = dw.scan_mut().begin();
    Some(Self {
      manager,
      norm,
      scan_id,
      initial,
      active: true,
    })
  }

  #[inline]
  pub(super) fn manager(&self) -> &Arc<WatcherManager> {
    self.manager
  }

  #[inline]
  pub(super) fn dir(&self) -> &InternedPath {
    &self.norm
  }

  pub(super) fn snapshot(&self) -> Option<ScanRoundConfig> {
    if self.manager.is_closed() {
      return None;
    }
    let dw = self.manager.directories.get(&self.norm)?;
    if !dw.scan().matches_id(self.scan_id) {
      return None;
    }
    let watched_paths = dw.routes().entry_subscribers().watched_target_paths();
    Some(ScanRoundConfig {
      initial: self.initial,
      nested_watching: dw.nested_watching,
      watched_paths,
    })
  }

  pub(super) fn control(&self) -> ScanControl {
    if self.manager.is_closed() {
      return ScanControl::Stop;
    }
    match self.manager.directories.get(&self.norm) {
      Some(dw) if dw.scan().matches_id(self.scan_id) => {
        if dw.scan().has_scan_again() {
          ScanControl::Restart
        } else {
          ScanControl::Continue
        }
      }
      _ => ScanControl::Stop,
    }
  }

  pub(super) fn commit<R>(&self, f: impl FnOnce(&mut DirectoryWatcher) -> R) -> Option<R> {
    if self.manager.is_closed() {
      return None;
    }
    let mut dw = self.manager.directories.get_mut(&self.norm)?;
    if !dw.scan().matches_id(self.scan_id) {
      return None;
    }
    Some(f(&mut dw))
  }

  pub(super) fn is_active(&self) -> bool {
    !self.manager.is_closed()
      && self.manager.directories.get(&self.norm).is_some_and(|dw| {
        dw.scan().matches_id(self.scan_id) && dw.nested_watching && dw.exists_on_disk
      })
  }

  pub(super) fn is_child_active(&self, child_dir: &InternedPath) -> bool {
    !self.manager.is_closed()
      && self.manager.directories.get(&self.norm).is_some_and(|dw| {
        dw.scan().matches_id(self.scan_id)
          && dw.nested_watching
          && dw.exists_on_disk
          && dw.directories.contains(child_dir)
      })
  }

  fn restart(&mut self) -> bool {
    if self.manager.is_closed() {
      return false;
    }
    let Some(mut dw) = self.manager.directories.get_mut(&self.norm) else {
      return false;
    };
    if !dw.scan().matches_id(self.scan_id) {
      return false;
    }
    // Preserve `self.initial` on early restart just like Watchpack's `doScan(initial)`.
    self.scan_id = dw.scan_mut().begin();
    true
  }

  fn complete_round(&mut self) -> bool {
    let rerun = self
      .manager
      .directories
      .get_mut(&self.norm)
      .and_then(|mut dw| {
        dw.scan_mut()
          .finish(self.scan_id, !self.manager.is_closed())
      });
    if let Some(restart) = rerun {
      self.scan_id = restart.scan_id;
      self.initial = restart.mode.is_initial();
      true
    } else {
      self.active = false;
      false
    }
  }

  #[inline(never)]
  pub(super) async fn run(mut self, ancestry: &ScanAncestry) -> SingleScanOutput {
    let mut out = SingleScanOutput::empty(self.norm.clone());

    loop {
      let Some(config) = self.snapshot() else {
        break;
      };
      match scan_watched_directory(&self, config, ancestry).await {
        DirectoryScanOutcome::Done {
          events,
          child_dirs,
          already_scanned_children,
          symlink_watch_patterns,
          dir_read,
        } => {
          out.record_round(
            dir_read,
            events,
            child_dirs,
            already_scanned_children,
            symlink_watch_patterns,
          );
        }
        DirectoryScanOutcome::Restart => {
          if self.restart() {
            continue;
          }
          break;
        }
        DirectoryScanOutcome::Stop => break,
      }

      if !self.complete_round() {
        on_scan_finished(&self.norm);
        break;
      }
    }

    out
  }
}

impl Drop for ScanTask<'_> {
  fn drop(&mut self) {
    if self.active
      && let Some(mut dw) = self.manager.directories.get_mut(&self.norm)
    {
      dw.scan_mut().finish(self.scan_id, false);
    }
  }
}
