use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  testing::{NativeReducePlanProbe, reduce_plan_paths, watcher_counts},
};
use tokio::sync::mpsc;

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
}

#[test]
fn reduce_plan_under_limit_keeps_every_path_non_recursive() {
  let planned = reduce_plan_paths(
    vec![ip("/repo/packages/a"), ip("/repo/packages/b")],
    4,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (ip("/repo/packages/a"), false, vec![ip("/repo/packages/a")]),
      (ip("/repo/packages/b"), false, vec![ip("/repo/packages/b")]),
    ]
  );
}

#[test]
fn reduce_plan_merges_tightest_subtree_using_cost_bias() {
  let planned = reduce_plan_paths(
    vec![
      ip("/repo/apps/web/src"),
      ip("/repo/apps/web/test"),
      ip("/repo/apps/web/assets"),
      ip("/repo/packages/core/src"),
    ],
    2,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (
        ip("/repo/apps/web"),
        true,
        vec![
          ip("/repo/apps/web/assets"),
          ip("/repo/apps/web/src"),
          ip("/repo/apps/web/test"),
        ],
      ),
      (
        ip("/repo/packages/core/src"),
        false,
        vec![ip("/repo/packages/core/src")],
      ),
    ]
  );
}

#[test]
fn reduce_plan_never_merges_across_symlinks() {
  let planned = reduce_plan_paths(
    vec![
      ip("/repo/packages/real1/src"),
      ip("/repo/packages/real2/src"),
      ip("/repo/packages/linked/sub"),
    ],
    2,
    |path| path.as_str() == "/repo/packages/linked",
  );
  // Detaching /repo/packages/linked splits /repo/packages so real1 + real2 merge
  // under /repo/packages while /repo/packages/linked/sub stays isolated.
  assert_eq!(
    planned,
    vec![
      (
        ip("/repo/packages"),
        true,
        vec![
          ip("/repo/packages/real1/src"),
          ip("/repo/packages/real2/src"),
        ],
      ),
      (
        ip("/repo/packages/linked/sub"),
        false,
        vec![ip("/repo/packages/linked/sub")],
      ),
    ]
  );
}

#[test]
fn reduce_plan_merges_active_parent_with_active_children() {
  let planned = reduce_plan_paths(
    vec![
      ip("/repo/pkg"),
      ip("/repo/pkg/a"),
      ip("/repo/pkg/b"),
      ip("/repo/other"),
    ],
    2,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (ip("/repo/other"), false, vec![ip("/repo/other")]),
      (
        ip("/repo/pkg"),
        true,
        vec![ip("/repo/pkg"), ip("/repo/pkg/a"), ip("/repo/pkg/b")],
      ),
    ]
  );
}

#[tokio::test]
async fn native_event_source_reduce_plan_merges_routes_and_unmerges() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let group = root.join("group");
  let mut subdirs = Vec::new();
  for name in ["d1", "d2", "d3", "d4"] {
    let dir = group.join(name);
    fs::create_dir_all(&dir).expect("create subdir");
    fs::write(dir.join("index.js"), "v0").expect("write initial");
    subdirs.push(dir);
  }

  let mut probe = NativeReducePlanProbe::new(2);
  let handles: Vec<_> = subdirs
    .iter()
    .map(|dir| probe.acquire(&InternedPath::from(dir)))
    .collect();
  probe.flush_plan().expect("flush reduced plan");

  let group_interned = InternedPath::from(&group);
  let watched = probe.watched_paths();
  assert!(
    watched.contains(&group_interned),
    "expected merged recursive watch at {group_interned:?}, got {watched:?}"
  );
  for handle in &handles {
    assert!(probe.is_covered_by_recursive(*handle));
  }

  tokio::time::sleep(Duration::from_millis(80)).await;
  fs::write(subdirs[1].join("index.js"), "v1").expect("edit merged subdir file");
  let routed = probe
    .recv_entry_for_dir(handles[1], Duration::from_secs(5))
    .await
    .expect("receive routed event via merged recursive OS watch");
  assert_eq!(routed.0.as_deref(), Some("index.js"));

  for handle in handles.iter().skip(1) {
    probe.release(*handle);
  }
  probe.flush_plan().expect("flush unmerged plan");

  assert!(!probe.is_covered_by_recursive(handles[0]));
  let watched_after = probe.watched_paths();
  assert!(
    watched_after.contains(&InternedPath::from(&subdirs[0])),
    "expected non-recursive watch restored at {:?}, got {watched_after:?}",
    subdirs[0]
  );
  probe.close();
}

#[derive(Clone, Default)]
struct SmokeRecorder {
  changed: Arc<Mutex<Vec<String>>>,
  notify_tx: Option<mpsc::UnboundedSender<()>>,
}

impl SmokeRecorder {
  fn with_notifier() -> (Self, mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        changed: Arc::new(Mutex::new(Vec::new())),
        notify_tx: Some(tx),
      },
      rx,
    )
  }

  fn clear(&self) {
    self.changed.lock().expect("lock changed").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .changed
      .lock()
      .expect("lock changed")
      .iter()
      .any(|item| Path::new(item) == path)
  }
}

impl EventAggregateHandler for SmokeRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    if let Some(tx) = &self.notify_tx {
      let _ = tx.send(());
    }
  }
}

impl EventHandler for SmokeRecorder {}

#[tokio::test]
async fn fs_watcher_with_many_dirs_notifies_and_cleans_up() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let mut dirs = Vec::new();
  for i in 0..24 {
    let dir = root.join(format!("mod_{i:02}"));
    fs::create_dir_all(&dir).expect("create module dir");
    let file = dir.join("index.js");
    fs::write(&file, "v0").expect("write file");
    let past = SystemTime::now() - Duration::from_secs(5);
    fs::OpenOptions::new()
      .write(true)
      .open(&file)
      .expect("open file")
      .set_modified(past)
      .expect("set mtime");
    dirs.push(dir);
  }

  let (events, mut rx) = SmokeRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let dir_interned: Vec<InternedPath> = dirs.iter().map(InternedPath::from).collect();
  watcher
    .watch(
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (dir_interned.clone().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  let target_dir = &dirs[15];
  fs::write(target_dir.join("index.js"), "v1").expect("edit mod_15");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while !events.has_changed(target_dir) {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(!remaining.is_zero(), "timed out waiting for mod_15 change");
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  watcher
    .watch(
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), dir_interned.into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}
