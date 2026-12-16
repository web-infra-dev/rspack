use std::{fs, time::SystemTime};

use rspack_paths::{InternedPath, Utf8Path};
use rspack_watcher::{TimeInfoEntry, testing::ScanHarness};

pub fn set_modified(path: &InternedPath, mtime: SystemTime) {
  let mut options = fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    options.write(true).custom_flags(0x0200_0000);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(path)
    .expect("open fixture")
    .set_modified(mtime)
    .expect("set fixture mtime");
}

// Native recovery can scan freshly created siblings before the test sets their mtimes.
// Keep the process-wide accuracy probe attached only to its initial scan.
pub async fn coarse_file(base: &Utf8Path, round: SystemTime) -> impl Fn(u64) {
  let file = InternedPath::from(base.join("coarse"));
  fs::write(&file, "coarse").expect("create coarse file");
  set_modified(&file, round);
  let watcher = ScanHarness::new(Default::default(), false);
  let delta = watcher
    .update(
      (vec![file.clone()], vec![]),
      Default::default(),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("register coarse file");
  watcher
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  move |expected| {
    let (entries, _) = watcher.collect_time_info_entries();
    let (_, entry) = entries
      .iter()
      .find(|(name, _)| name == file.as_str())
      .expect("file entry");
    let TimeInfoEntry::Entry {
      accuracy,
      safe_time,
      timestamp,
    } = entry
    else {
      panic!("expected file time info");
    };
    assert_eq!(*accuracy, expected);
    assert_eq!(*safe_time, timestamp + expected);
  }
}
