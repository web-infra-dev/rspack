use std::{
  fs,
  time::{Duration, SystemTime},
};

use notify::{Event, EventKind, event::CreateKind};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::testing::{AnalyzedEvents, DirectoryAnalyzer};

pub struct Fixture {
  pub analyzer: DirectoryAnalyzer,
  pub parent: InternedPath,
  pub dir: InternedPath,
  pub marker: InternedPath,
  _tmp: tempfile::TempDir,
}

pub fn scan_start() -> SystemTime {
  // Exclude setup events even on filesystems with a recent birthtime.
  SystemTime::now() + Duration::from_secs(60)
}

impl Fixture {
  pub fn new(relative: &str) -> Self {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let parent = InternedPath::from(root.join("src"));
    let dir = InternedPath::from(parent.join(relative));
    let marker = InternedPath::from(parent.join("marker.js"));
    fs::create_dir_all(&dir).expect("create directory");
    Self {
      analyzer: DirectoryAnalyzer::default(),
      parent,
      dir,
      marker,
      _tmp: tmp,
    }
  }

  pub async fn watch(
    &self,
    files: &[&InternedPath],
    dirs: &[&InternedPath],
    missing: &[&InternedPath],
  ) {
    let added = |paths: &[&InternedPath]| (paths.iter().copied().cloned().collect(), vec![]);
    self
      .analyzer
      .update(added(files), added(dirs), added(missing))
      .await
      .expect("register paths");
    self.analyzer.scan(scan_start());
    self
      .analyzer
      .update(Default::default(), Default::default(), Default::default())
      .await
      .expect("finish scan");
  }

  pub fn notify(&self, path: &InternedPath, kind: EventKind) {
    self
      .analyzer
      .on_native_event(Event::new(kind).add_path(path.as_std_path().to_owned()));
  }

  // The analyzer processes the marker after the preceding entry stats.
  pub fn send_marker(&self) {
    fs::write(&self.marker, "ready").expect("create marker");
    self.notify(&self.marker, EventKind::Create(CreateKind::File));
  }

  pub async fn next_batch(&mut self) -> AnalyzedEvents {
    tokio::time::timeout(Duration::from_secs(5), self.analyzer.next_event_batch())
      .await
      .expect("expected a watcher event")
  }
}
