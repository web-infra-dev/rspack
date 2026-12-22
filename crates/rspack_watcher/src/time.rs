use std::{
  sync::atomic::{AtomicU64, Ordering},
  time::{SystemTime, UNIX_EPOCH},
};

use rspack_paths::{InternedPath, Utf8Path as Path};
use rspack_util::time::current_time;

use crate::{TimeInfoEntry, paths::os_dir_path};

static FS_ACCURACY: AtomicU64 = AtomicU64::new(2000);

pub(crate) fn fs_accuracy() -> u64 {
  FS_ACCURACY.load(Ordering::Relaxed)
}

#[cfg(feature = "testing")]
pub(crate) fn set_fs_accuracy_for_test(accuracy: u64) {
  FS_ACCURACY.store(accuracy, Ordering::Relaxed);
}

/// Match Node's `Stats.mtime`: `new Date(Math.round(mtimeMs))`.
pub(crate) fn mtime_to_millis(mtime: SystemTime) -> u64 {
  mtime.duration_since(UNIX_EPOCH).map_or(0, |duration| {
    (duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1_000_000.0).round()
      as u64
  })
}

/// Watchpack's `ensureFsAccuracy`, shared by all native watchers independently
/// of cache snapshots. Its `% 1` branch cannot match integer `Stats.mtime`.
pub(crate) fn mtime_accuracy(mtime: SystemTime) -> u64 {
  let mtime_ms = mtime_to_millis(mtime);
  let mut accuracy = fs_accuracy();
  loop {
    let next = if accuracy > 10 && !mtime_ms.is_multiple_of(10) {
      10
    } else if accuracy > 100 && !mtime_ms.is_multiple_of(100) {
      100
    } else if accuracy > 1000 && !mtime_ms.is_multiple_of(1000) {
      1000
    } else {
      accuracy
    };
    if next == accuracy {
      return accuracy;
    }
    match FS_ACCURACY.compare_exchange_weak(accuracy, next, Ordering::Relaxed, Ordering::Relaxed) {
      Ok(_) => return next,
      Err(current) => accuracy = current,
    }
  }
}

pub(crate) fn mtime_safe_time(mtime: SystemTime) -> u64 {
  current_time()
    .min(mtime_to_millis(mtime))
    .saturating_add(fs_accuracy())
}

pub(crate) fn metadata_mtime(metadata: &std::fs::Metadata) -> Option<SystemTime> {
  metadata.modified().or_else(|_| metadata.created()).ok()
}

pub(crate) fn disk_mtime(path: &InternedPath) -> Option<SystemTime> {
  os_dir_path(path)
    .metadata()
    .ok()
    .and_then(|metadata| metadata_mtime(&metadata))
}

pub(crate) fn probe_directory(path: &Path) -> (bool, bool, Option<SystemTime>) {
  let Some(lstat) = std::fs::symlink_metadata(path).ok() else {
    return (false, false, None);
  };
  let is_symlink = lstat.file_type().is_symlink();
  let meta = if is_symlink {
    std::fs::metadata(path).ok()
  } else {
    Some(lstat)
  };
  let Some(meta) = meta.filter(std::fs::Metadata::is_dir) else {
    return (false, is_symlink, None);
  };
  (true, is_symlink, metadata_mtime(&meta))
}

/// One value of watchpack's `files` map, as written by `setFileTime`: the mtime
/// a path was last seen with, plus the safe time and accuracy fixed at that
/// observation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FileTime {
  pub(crate) mtime: SystemTime,
  pub(crate) safe_time: u64,
  accuracy: u64,
}

impl FileTime {
  /// watchpack `setFileTime(initial = true)`: the path was found on disk by a
  /// scan, so only its mtime says when it changed — the safe time is that
  /// mtime padded by the filesystem's timestamp accuracy.
  pub(crate) fn initial(mtime: SystemTime) -> Self {
    let mtime_ms = mtime_to_millis(mtime);
    let accuracy = mtime_accuracy(mtime);
    Self {
      mtime,
      safe_time: current_time().min(mtime_ms).saturating_add(accuracy),
      accuracy,
    }
  }

  /// watchpack's `fixupEntryAccuracy`: a record taken while the filesystem
  /// accuracy was coarser is read with the accuracy learned since.
  pub(crate) fn narrowed(self) -> Self {
    self.narrowed_with(fs_accuracy())
  }

  pub(crate) fn narrowed_with(self, accuracy: u64) -> Self {
    if self.accuracy <= accuracy {
      return self;
    }
    Self {
      safe_time: self.safe_time - self.accuracy + accuracy,
      accuracy,
      ..self
    }
  }

  /// watchpack `setFileTime(initial = false)`: a live event just reported the
  /// path. The change happened no later than now, whatever mtime the new
  /// content carries (a restored backup, a timestamp-preserving copy), so the
  /// safe time is now, exactly.
  pub(crate) fn observed(mtime: SystemTime) -> Self {
    mtime_accuracy(mtime);
    Self {
      mtime,
      safe_time: current_time(),
      accuracy: 0,
    }
  }

  pub(crate) fn from_safe_time(safe_time: u64) -> Self {
    Self {
      mtime: UNIX_EPOCH,
      safe_time,
      accuracy: 0,
    }
  }

  pub(crate) fn to_time_info_entry(self) -> TimeInfoEntry {
    self.to_time_info_entry_with(fs_accuracy())
  }

  pub(crate) fn to_time_info_entry_with(self, accuracy: u64) -> TimeInfoEntry {
    let time = self.narrowed_with(accuracy);
    TimeInfoEntry::Entry {
      safe_time: time.safe_time,
      timestamp: mtime_to_millis(time.mtime),
      accuracy: time.accuracy,
    }
  }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReportedBaseline {
  #[default]
  Unknown,
  Present(SystemTime),
  Directory(Option<SystemTime>),
  Absent,
}

#[derive(Default)]
pub(crate) struct FileRecord {
  /// Last observation exported by `collect_time_info_entries`.
  pub(crate) time: Option<FileTime>,
  /// State the build already knows from registration or a reported event.
  pub(crate) reported: ReportedBaseline,
}

impl FileRecord {
  pub(crate) fn set_time(
    &mut self,
    mtime: SystemTime,
    initial: bool,
    ignore_when_equal: bool,
  ) -> bool {
    // Seeing the file again clears a reported absence or stale directory baseline.
    // A scan that only records its time must still let the file's first event through.
    self.clear_absent();
    if matches!(self.reported, ReportedBaseline::Directory(_)) {
      self.reported = ReportedBaseline::Unknown;
    }
    if ignore_when_equal && self.time.is_some_and(|time| time.mtime == mtime) {
      return false;
    }
    self.time = Some(if initial {
      FileTime::initial(mtime)
    } else {
      FileTime::observed(mtime)
    });
    true
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.time.is_none() && self.reported == ReportedBaseline::Unknown
  }

  pub(crate) fn clear_present(&mut self) {
    self.time = None;
    if self.reported != ReportedBaseline::Absent {
      self.reported = ReportedBaseline::Unknown;
    }
  }

  pub(crate) fn clear_absent(&mut self) {
    if self.reported == ReportedBaseline::Absent {
      self.reported = ReportedBaseline::Unknown;
    }
  }
}
