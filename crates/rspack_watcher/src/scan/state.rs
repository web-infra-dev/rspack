use std::sync::atomic::{AtomicU64, Ordering};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;

static NEXT_SCAN_ID: AtomicU64 = AtomicU64::new(1);

fn next_scan_id() -> u64 {
  NEXT_SCAN_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanMode {
  Initial,
  Incremental,
}

impl ScanMode {
  pub(crate) fn from_initial(initial: bool) -> Self {
    if initial {
      Self::Initial
    } else {
      Self::Incremental
    }
  }

  pub(crate) fn is_initial(self) -> bool {
    matches!(self, Self::Initial)
  }

  fn merge(self, next: Self) -> Self {
    match (self, next) {
      (Self::Initial, Self::Initial) => Self::Initial,
      _ => Self::Incremental,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScanRestart {
  pub(crate) scan_id: u64,
  pub(crate) mode: ScanMode,
}

#[derive(Debug, Clone)]
enum InitialScanState {
  Pending { removed: InternedPathSet },
  Finished { finished_at: u64 },
}

impl Default for InitialScanState {
  fn default() -> Self {
    Self::Pending {
      removed: InternedPathSet::default(),
    }
  }
}

#[derive(Debug, Clone)]
struct ActiveScan {
  id: u64,
  scan_again: Option<ScanMode>,
  live_updated: InternedPathSet,
}

/// Per-directory scan lifecycle state machine covering initial-scan completion,
/// active scan generation tracking, coalesced re-scan requests, and live updates.
#[derive(Debug, Clone)]
pub(crate) struct ScanState {
  initial: InitialScanState,
  active: Option<ActiveScan>,
  pending_missing_checks: InternedPathSet,
  #[cfg(feature = "testing")]
  last_scan_id: u64,
}

impl ScanState {
  pub(crate) fn new() -> Self {
    Self {
      initial: InitialScanState::default(),
      active: None,
      pending_missing_checks: InternedPathSet::default(),
      #[cfg(feature = "testing")]
      last_scan_id: next_scan_id(),
    }
  }

  pub(crate) fn is_initial(&self) -> bool {
    matches!(self.initial, InitialScanState::Pending { .. })
  }

  pub(crate) fn is_scanning(&self) -> bool {
    self.active.is_some()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn needs_initial_scan(&self) -> bool {
    self.is_initial() && !self.is_scanning()
  }

  pub(crate) fn last_scan_finished_at(&self) -> u64 {
    match self.initial {
      InitialScanState::Pending { .. } => 0,
      InitialScanState::Finished { finished_at } => finished_at,
    }
  }

  pub(crate) fn record_pending_missing_check(&mut self, entry: InternedPath) {
    self.pending_missing_checks.insert(entry);
  }

  pub(crate) fn take_pending_missing_checks(&mut self) -> InternedPathSet {
    std::mem::take(&mut self.pending_missing_checks)
  }

  pub(crate) fn clear_pending_missing_checks(&mut self) {
    self.pending_missing_checks.clear();
  }

  pub(crate) fn was_removed_during_initial(&self, norm: &InternedPath) -> bool {
    match &self.initial {
      InitialScanState::Pending { removed } => removed.contains(norm),
      InitialScanState::Finished { .. } => false,
    }
  }

  pub(crate) fn record_initial_removed(&mut self, norm: &InternedPath) {
    if let InitialScanState::Pending { removed } = &mut self.initial {
      removed.insert(norm.clone());
    }
  }

  pub(crate) fn clear_initial_removed(&mut self) {
    if let InitialScanState::Pending { removed } = &mut self.initial {
      removed.clear();
    }
  }

  pub(crate) fn mark_scan_finished(&mut self) -> u64 {
    let finished_at = current_time();
    self.initial = InitialScanState::Finished { finished_at };
    finished_at
  }

  pub(crate) fn has_scan_again(&self) -> bool {
    self
      .active
      .as_ref()
      .is_some_and(|scan| scan.scan_again.is_some())
  }

  pub(crate) fn restart_mode(&self, current_mode: ScanMode) -> Option<ScanMode> {
    let again = self.active.as_ref()?.scan_again?;
    if current_mode.is_initial() || again.is_initial() {
      Some(ScanMode::Initial)
    } else {
      Some(ScanMode::Incremental)
    }
  }

  pub(crate) fn has_initial_scan_again(&self) -> bool {
    self
      .active
      .as_ref()
      .is_some_and(|scan| scan.scan_again == Some(ScanMode::Initial))
  }

  pub(crate) fn is_live_updated(&self, path: &InternedPath) -> bool {
    self
      .active
      .as_ref()
      .is_some_and(|scan| scan.live_updated.contains(path))
  }

  #[cfg(feature = "testing")]
  pub(crate) fn scan_id(&self) -> u64 {
    self
      .active
      .as_ref()
      .map_or(self.last_scan_id, |scan| scan.id)
  }

  pub(crate) fn matches_id(&self, scan_id: u64) -> bool {
    self.active.as_ref().is_some_and(|scan| scan.id == scan_id)
  }

  pub(crate) fn cancel(&mut self) {
    #[cfg(feature = "testing")]
    {
      self.last_scan_id = next_scan_id();
    }
    self.active = None;
    self.pending_missing_checks.clear();
  }

  pub(crate) fn begin(&mut self) -> u64 {
    let id = next_scan_id();
    #[cfg(feature = "testing")]
    {
      self.last_scan_id = id;
    }
    self.active = Some(ActiveScan {
      id,
      scan_again: None,
      live_updated: InternedPathSet::default(),
    });
    id
  }

  pub(crate) fn request_again(&mut self, mode: ScanMode) {
    if let Some(scan) = &mut self.active {
      scan.scan_again = Some(scan.scan_again.map_or(mode, |prev| prev.merge(mode)));
    }
  }

  pub(crate) fn finish(&mut self, scan_id: u64, allow_restart: bool) -> Option<ScanRestart> {
    let active = self.active.as_ref()?;
    if active.id != scan_id {
      return None;
    }
    if allow_restart && let Some(mode) = active.scan_again {
      let next_id = self.begin();
      return Some(ScanRestart {
        scan_id: next_id,
        mode,
      });
    }
    self.active = None;
    if allow_restart && self.is_initial() {
      self.mark_scan_finished();
    }
    None
  }

  pub(crate) fn record_live_update(&mut self, path: &InternedPath) {
    if let Some(scan) = &mut self.active {
      scan.live_updated.insert(path.clone());
    }
  }
}
