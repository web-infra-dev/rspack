#[cfg(unix)]
mod unix_top_level_follow_symlinks {
  #[cfg(target_os = "linux")]
  mod recreated_parent;

  use std::{
    fs,
    os::unix::fs::symlink,
    path::MAIN_SEPARATOR,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
  };

  use notify::RecursiveMode;
  use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
  use rspack_util::fx_hash::FxHashSet;
  use rspack_watcher::{
    EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored,
    FsWatcherOptions, TimeInfoEntries, TimeInfoEntry, testing::DirectoryAnalyzer,
  };
  use tokio::sync::mpsc;

  #[derive(Debug, Clone, PartialEq, Eq)]
  enum UndelayedEvent {
    Change(String),
    Remove(String),
    ContextRemove(String),
  }

  #[derive(Debug, Clone)]
  struct AggregatedBatch {
    changed: FxHashSet<String>,
    deleted: FxHashSet<String>,
  }

  struct ChannelHandlers {
    agg_tx: mpsc::UnboundedSender<AggregatedBatch>,
    raw_events: Arc<Mutex<Vec<UndelayedEvent>>>,
  }

  type RawEvents = Arc<Mutex<Vec<UndelayedEvent>>>;

  struct HandlerPair {
    aggregate: Box<dyn EventAggregateHandler + Send>,
    undelayed: Box<dyn EventHandler + Send>,
    rx: mpsc::UnboundedReceiver<AggregatedBatch>,
    raw_events: RawEvents,
  }

  impl ChannelHandlers {
    fn pair() -> HandlerPair {
      let (agg_tx, rx) = mpsc::unbounded_channel();
      let raw_events = Arc::new(Mutex::new(Vec::new()));
      let aggregate = Box::new(Self {
        agg_tx: agg_tx.clone(),
        raw_events: Arc::clone(&raw_events),
      });
      let undelayed = Box::new(Self {
        agg_tx,
        raw_events: Arc::clone(&raw_events),
      });
      HandlerPair {
        aggregate,
        undelayed,
        rx,
        raw_events,
      }
    }
  }

  impl EventAggregateHandler for ChannelHandlers {
    fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
      let _ = self.agg_tx.send(AggregatedBatch { changed, deleted });
    }
  }

  impl EventHandler for ChannelHandlers {
    fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
      self
        .raw_events
        .lock()
        .expect("raw_events poisoned")
        .push(UndelayedEvent::Change(changed_file));
      Ok(())
    }

    fn on_delete(&self, deleted_file: String) -> rspack_error::Result<()> {
      self
        .raw_events
        .lock()
        .expect("raw_events poisoned")
        .push(UndelayedEvent::Remove(deleted_file));
      Ok(())
    }

    fn on_context_remove(&self, removed_file: String) -> rspack_error::Result<()> {
      self
        .raw_events
        .lock()
        .expect("raw_events poisoned")
        .push(UndelayedEvent::ContextRemove(removed_file));
      Ok(())
    }
  }

  struct WatchHarness {
    watcher: FsWatcher,
    watched_files: Vec<InternedPath>,
    watched_dirs: Vec<InternedPath>,
    watched_missing: Vec<InternedPath>,
  }

  impl WatchHarness {
    fn new(follow_symlinks: bool, ignored: FsWatcherIgnored) -> Self {
      Self {
        watcher: FsWatcher::new(
          FsWatcherOptions {
            follow_symlinks,
            aggregate_timeout: Some(50),
            ..Default::default()
          },
          ignored,
        ),
        watched_files: Vec::new(),
        watched_dirs: Vec::new(),
        watched_missing: Vec::new(),
      }
    }

    async fn watch_set(
      &mut self,
      files: Vec<InternedPath>,
      dirs: Vec<InternedPath>,
      missing: Vec<InternedPath>,
      start_time: SystemTime,
    ) -> (
      mpsc::UnboundedReceiver<AggregatedBatch>,
      Arc<Mutex<Vec<UndelayedEvent>>>,
    ) {
      let added_files: Vec<_> = files
        .iter()
        .filter(|p| !self.watched_files.contains(p))
        .cloned()
        .collect();
      let removed_files: Vec<_> = self
        .watched_files
        .iter()
        .filter(|p| !files.contains(p))
        .cloned()
        .collect();
      let added_dirs: Vec<_> = dirs
        .iter()
        .filter(|p| !self.watched_dirs.contains(p))
        .cloned()
        .collect();
      let removed_dirs: Vec<_> = self
        .watched_dirs
        .iter()
        .filter(|p| !dirs.contains(p))
        .cloned()
        .collect();
      let added_missing: Vec<_> = missing
        .iter()
        .filter(|p| !self.watched_missing.contains(p))
        .cloned()
        .collect();
      let removed_missing: Vec<_> = self
        .watched_missing
        .iter()
        .filter(|p| !missing.contains(p))
        .cloned()
        .collect();

      self.watched_files = files;
      self.watched_dirs = dirs;
      self.watched_missing = missing;

      let HandlerPair {
        aggregate,
        undelayed,
        rx,
        raw_events,
      } = ChannelHandlers::pair();
      self
        .watcher
        .watch(
          (added_files.into_iter(), removed_files.into_iter()),
          (added_dirs.into_iter(), removed_dirs.into_iter()),
          (added_missing.into_iter(), removed_missing.into_iter()),
          start_time,
          aggregate,
          undelayed,
        )
        .await;
      (rx, raw_events)
    }

    async fn close(self) {
      self.watcher.close().await.expect("close watcher");
    }
  }

  fn to_str(path: &Path) -> String {
    path.as_str().to_owned()
  }

  fn find_time_info<'a>(entries: &'a TimeInfoEntries, key: &str) -> Option<&'a TimeInfoEntry> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
  }

  async fn wait_for_batch(
    rx: &mut mpsc::UnboundedReceiver<AggregatedBatch>,
    predicate: impl Fn(&AggregatedBatch) -> bool,
  ) -> AggregatedBatch {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      assert!(
        !remaining.is_zero(),
        "timed out waiting for aggregated batch"
      );
      let batch = tokio::time::timeout(remaining, rx.recv())
        .await
        .expect("timed out waiting for aggregated batch")
        .expect("channel closed before matching batch arrived");
      if predicate(&batch) {
        return batch;
      }
    }
  }

  fn setup_fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    (temp, root)
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_file_symlink_aliases_multihop_unwatch_and_time_info() {
    let (_temp, root) = setup_fixture();
    let real_dir = root.join("real");
    let hop2_dir = root.join("hop2");
    fs::create_dir_all(&real_dir).expect("create real_dir");
    let real_file = real_dir.join("a.js");
    fs::write(&real_file, "v1").expect("write real_file");

    let link1 = root.join("link1");
    let link2 = root.join("link2");
    symlink(&real_dir, &hop2_dir).expect("symlink hop2");
    symlink(&hop2_dir, &link1).expect("symlink link1");
    symlink(&real_dir, &link2).expect("symlink link2");

    let logical1 = InternedPath::from(link1.join("a.js"));
    let logical2 = InternedPath::from(link2.join("a.js"));

    // Age out initial setup writes so FSEvents cannot deliver late setup events.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let (mut rx, raw_events) = harness
      .watch_set(
        vec![logical1.clone(), logical2.clone()],
        vec![],
        vec![],
        SystemTime::now(),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    while rx.try_recv().is_ok() {}
    raw_events.lock().expect("raw_events").clear();

    let (file_ti, dir_ti) = harness.watcher.collect_time_info_entries();
    assert!(dir_ti.is_empty(), "expected no dir timestamps: {dir_ti:?}");
    assert!(
      matches!(
        find_time_info(&file_ti, &to_str(&real_file)),
        Some(TimeInfoEntry::Entry { .. })
      ),
      "real file must be in fileTimestamps: {file_ti:?}"
    );
    for hop in [&link1, &hop2_dir, &link2] {
      assert!(
        matches!(
          find_time_info(&file_ti, &to_str(hop)),
          Some(TimeInfoEntry::Entry { .. })
        ),
        "symlink hop {hop:?} must be in fileTimestamps: {file_ti:?}"
      );
    }
    assert!(
      find_time_info(&file_ti, logical1.as_str()).is_none(),
      "logical symlink path must not appear in fileTimestamps: {file_ti:?}"
    );

    fs::write(&real_file, "v2").expect("update real_file");
    let l1_str = to_str(logical1.as_path());
    let l2_str = to_str(logical2.as_path());
    let real_str = to_str(&real_file);
    let batch = wait_for_batch(&mut rx, |b| {
      b.changed.contains(&l1_str) && b.changed.contains(&l2_str)
    })
    .await;
    assert!(!batch.changed.contains(&real_str), "{batch:?}");

    {
      let raw = raw_events.lock().expect("raw_events");
      assert!(
        raw.contains(&UndelayedEvent::Change(l1_str.clone())),
        "{raw:?}"
      );
      assert!(
        raw.contains(&UndelayedEvent::Change(l2_str.clone())),
        "{raw:?}"
      );
      assert!(
        !raw.contains(&UndelayedEvent::Change(real_str.clone())),
        "undelayed must report logical paths, not real path: {raw:?}"
      );
    }

    // Unwatch alias 1; alias 2 must continue receiving updates (#21).
    let (mut rx2, raw_events2) = harness
      .watch_set(vec![logical2.clone()], vec![], vec![], SystemTime::now())
      .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx2.try_recv().is_ok() {}
    raw_events2.lock().expect("raw_events2").clear();

    fs::write(&real_file, "v3").expect("update real_file again");
    let batch2 = wait_for_batch(&mut rx2, |b| b.changed.contains(&l2_str)).await;
    assert!(!batch2.changed.contains(&l1_str), "{batch2:?}");
    {
      let raw2 = raw_events2.lock().expect("raw_events2");
      assert!(raw2.contains(&UndelayedEvent::Change(l2_str)), "{raw2:?}");
      assert!(!raw2.contains(&UndelayedEvent::Change(l1_str)), "{raw2:?}");
    }

    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_symlink_cycle_does_not_loop() {
    let (_temp, root) = setup_fixture();
    let loop_a = root.join("loop_a");
    let loop_b = root.join("loop_b");
    symlink(&loop_b, &loop_a).expect("symlink loop_a");
    symlink(&loop_a, &loop_b).expect("symlink loop_b");

    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let _ = harness
      .watch_set(
        vec![InternedPath::from(loop_a.join("index.js"))],
        vec![InternedPath::from(loop_a)],
        vec![],
        SystemTime::now(),
      )
      .await;
    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_symlink_hop_watches_parent_dir_and_reports_unlink() {
    let (_temp, root) = setup_fixture();
    let app = root.join("app");
    let outside = root.join("outside");
    fs::create_dir_all(&app).expect("create app");
    fs::create_dir_all(&outside).expect("create outside");
    let outside_file = outside.join("a.js");
    fs::write(&outside_file, "v1").expect("write outside_file");
    let link = app.join("link");
    symlink(&outside, &link).expect("symlink link");

    // Verify Linux WatcherDirectoriesAnalyzer monitors the hop parent (`app`), not `app/link`.
    let analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
    analyzer
      .update(
        (vec![InternedPath::from(link.clone())], vec![]),
        (vec![InternedPath::from(outside.clone())], vec![]),
        (vec![], vec![]),
      )
      .await
      .expect("update analyzer");
    let patterns: FxHashSet<_> = analyzer.analyze().into_iter().collect();
    assert!(
      patterns.contains(&(InternedPath::from(app.clone()), RecursiveMode::NonRecursive)),
      "symlink hop must watch parent directory `app`: {patterns:?}"
    );
    assert!(
      patterns.contains(&(
        InternedPath::from(outside.clone()),
        RecursiveMode::NonRecursive
      )),
      "resolved dir must watch `outside`: {patterns:?}"
    );

    let logical_file = InternedPath::from(link.join("a.js"));
    let logical_str = to_str(logical_file.as_path());
    // Age out initial setup writes so FSEvents cannot deliver late setup events.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let (mut rx, raw_events) = harness
      .watch_set(vec![logical_file], vec![], vec![], SystemTime::now())
      .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    while rx.try_recv().is_ok() {}
    raw_events.lock().expect("raw_events").clear();

    fs::remove_file(&link).expect("unlink hop");
    let batch = wait_for_batch(&mut rx, |b| b.deleted.contains(&logical_str)).await;
    assert!(batch.deleted.contains(&logical_str), "{batch:?}");
    {
      let raw = raw_events.lock().expect("raw_events");
      assert!(
        raw.contains(&UndelayedEvent::Remove(logical_str)),
        "unlinking hop must emit undelayed remove for logical file: {raw:?}"
      );
    }

    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_missing_dangling_symlink_recovery_and_unmasked_file_alias() {
    let (_temp, root) = setup_fixture();
    let app = root.join("app");
    fs::create_dir_all(&app).expect("create app");
    let future_dir = root.join("future");
    let link = app.join("link");
    symlink(&future_dir, &link).expect("create dangling link");

    let missing_logical = InternedPath::from(link.join("a.js"));
    let missing_str = to_str(missing_logical.as_path());

    // Also verify a missing alias does not mask a separate file alias on initial-missing.
    let shared_absent = root.join("shared_absent");
    fs::create_dir_all(&shared_absent).expect("create shared_absent");
    let alias_file_dir = root.join("alias_file");
    let alias_miss_dir = root.join("alias_miss");
    symlink(&shared_absent, &alias_file_dir).expect("symlink alias_file_dir");
    symlink(&shared_absent, &alias_miss_dir).expect("symlink alias_miss_dir");
    let file_alias = InternedPath::from(alias_file_dir.join("absent.js"));
    let missing_alias = InternedPath::from(alias_miss_dir.join("absent.js"));
    let file_alias_str = to_str(file_alias.as_path());
    let missing_alias_str = to_str(missing_alias.as_path());

    // Age out symlink mtimes past FS_ACCURACY (2000ms) so initial scan does not
    // report the symlinks themselves as changed and overwrite initial-missing.
    tokio::time::sleep(Duration::from_millis(2150)).await;

    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let (mut rx, _raw) = harness
      .watch_set(
        vec![file_alias],
        vec![],
        vec![missing_logical, missing_alias],
        SystemTime::now(),
      )
      .await;

    let init_batch = wait_for_batch(&mut rx, |b| b.deleted.contains(&file_alias_str)).await;
    assert!(
      !init_batch.deleted.contains(&missing_str),
      "dangling missing must not report initial-missing: {init_batch:?}"
    );
    assert!(
      !init_batch.deleted.contains(&missing_alias_str),
      "missing alias must not report initial-missing: {init_batch:?}"
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    while rx.try_recv().is_ok() {}

    fs::create_dir_all(&future_dir).expect("create future_dir");
    fs::write(future_dir.join("a.js"), "created").expect("create target file");
    let recovered = wait_for_batch(&mut rx, |b| b.changed.contains(&missing_str)).await;
    assert!(recovered.changed.contains(&missing_str), "{recovered:?}");

    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_directory_symlink_aliases_trailing_slash_unwatch_and_time_info() {
    let (_temp, root) = setup_fixture();
    let app = root.join("app");
    let outside = root.join("outside");
    let real = outside.join("real");
    fs::create_dir_all(&app).expect("create app");
    fs::create_dir_all(&real).expect("create real");
    let real_file = real.join("a.js");
    let trigger_file = real.join("b.js");
    fs::write(&real_file, "v1").expect("write real_file");
    fs::write(&trigger_file, "b1").expect("write trigger_file");
    // Keep a future mtime on `b.js` so `trigger_event` bypasses attribute-only
    // age deduplication without touching disk or generating extra OS events.
    fs::File::options()
      .read(true)
      .open(&trigger_file)
      .expect("open trigger_file")
      .set_modified(SystemTime::now() + Duration::from_secs(60))
      .expect("set future mtime");

    let link1 = app.join("link1");
    let link2 = app.join("link2");
    symlink(&real, &link1).expect("symlink link1");
    symlink(&real, &link2).expect("symlink link2");

    let link2_trailing = PathBuf::from(format!("{link2}{MAIN_SEPARATOR}"));
    let dir1 = InternedPath::from(link1.clone());
    let dir2 = InternedPath::from(link2_trailing.clone());
    let dir1_str = to_str(dir1.as_path());
    let dir2_str = to_str(dir2.as_path());
    let real_str = to_str(&real);
    let real_file_str = to_str(&real_file);
    let trigger_file_str = to_str(&trigger_file);

    // Age out initial setup writes so FSEvents cannot deliver late setup events.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let (mut rx, raw_events) = harness
      .watch_set(
        vec![],
        vec![dir1.clone(), dir2.clone()],
        vec![],
        SystemTime::now(),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    while rx.try_recv().is_ok() {}
    raw_events.lock().expect("raw_events").clear();

    let (file_ti, dir_ti) = harness.watcher.collect_time_info_entries();
    assert!(
      matches!(
        find_time_info(&dir_ti, &real_str),
        Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
      ),
      "directoryTimestamps must export real dir: {dir_ti:?}"
    );
    assert!(
      find_time_info(&dir_ti, &dir1_str).is_none() && find_time_info(&dir_ti, &dir2_str).is_none(),
      "directoryTimestamps must not export symlink dirs: {dir_ti:?}"
    );
    assert!(
      matches!(
        find_time_info(&file_ti, &real_file_str),
        Some(TimeInfoEntry::Entry { .. })
      ),
      "fileTimestamps must export real/a.js: {file_ti:?}"
    );
    for hop in [&link1, &link2] {
      assert!(
        matches!(
          find_time_info(&file_ti, &to_str(hop)),
          Some(TimeInfoEntry::Entry { .. })
        ),
        "fileTimestamps must export hop {hop:?}: {file_ti:?}"
      );
    }

    fs::write(&real_file, "v2").expect("modify real_file");
    let batch = wait_for_batch(&mut rx, |b| {
      b.changed.contains(&dir1_str) && b.changed.contains(&dir2_str)
    })
    .await;
    assert!(!batch.changed.contains(&real_str), "{batch:?}");

    {
      let raw = raw_events.lock().expect("raw_events");
      assert!(
        raw.contains(&UndelayedEvent::Change(real_file_str.clone())),
        "undelayed must report real subpath: {raw:?}"
      );
      assert!(
        !raw.contains(&UndelayedEvent::Change(dir1_str.clone()))
          && !raw.contains(&UndelayedEvent::Change(dir2_str.clone())),
        "undelayed must not emit alias dir paths for child edits: {raw:?}"
      );
    }

    // Verify a single processed event deduplicates the undelayed real subpath across aliases.
    while rx.try_recv().is_ok() {}
    raw_events.lock().expect("raw_events").clear();
    harness
      .watcher
      .trigger_event(&InternedPath::from(trigger_file), FsEventKind::Change);
    let _ = wait_for_batch(&mut rx, |b| {
      b.changed.contains(&dir1_str) && b.changed.contains(&dir2_str)
    })
    .await;
    {
      let raw = raw_events.lock().expect("raw_events");
      let trigger_changes = raw
        .iter()
        .filter(|ev| matches!(ev, UndelayedEvent::Change(p) if p == &trigger_file_str))
        .count();
      assert_eq!(
        trigger_changes, 1,
        "undelayed must deduplicate real subpath across aliases: {raw:?}"
      );
    }

    // Unwatch dir1; dir2 (with trailing slash) must stay active.
    let (mut rx2, _raw2) = harness
      .watch_set(vec![], vec![dir2], vec![], SystemTime::now())
      .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx2.try_recv().is_ok() {}

    fs::write(&real_file, "v3").expect("modify real_file again");
    let batch2 = wait_for_batch(&mut rx2, |b| b.changed.contains(&dir2_str)).await;
    assert!(!batch2.changed.contains(&dir1_str), "{batch2:?}");

    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_dangling_directory_symlink_recovers_when_target_appears() {
    let (_temp, root) = setup_fixture();
    let app = root.join("app");
    fs::create_dir_all(&app).expect("create app");
    let future = root.join("future_ctx");
    let link = app.join("link");
    symlink(&future, &link).expect("create dangling directory link");

    let dir = InternedPath::from(link);
    let dir_str = to_str(dir.as_path());
    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let (mut rx, _) = harness
      .watch_set(vec![], vec![dir], vec![], SystemTime::now())
      .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    while rx.try_recv().is_ok() {}

    fs::create_dir_all(&future).expect("create future_ctx");
    fs::write(future.join("entry.js"), "ok").expect("write entry.js");
    let batch = wait_for_batch(&mut rx, |b| b.changed.contains(&dir_str)).await;
    assert!(batch.changed.contains(&dir_str), "{batch:?}");

    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_symlink_ignored_filters_logical_and_target() {
    let (_temp, root) = setup_fixture();
    let app = root.join("app");
    let real_ignored = root.join("ignored_real");
    fs::create_dir_all(&app).expect("create app");
    fs::create_dir_all(&real_ignored).expect("create real_ignored");
    let target_file = real_ignored.join("a.js");
    fs::write(&target_file, "v1").expect("write target_file");

    let hop = app.join("link");
    symlink(&real_ignored, &hop).expect("symlink hop");

    let ignored_logical_dir = app.join("skip_me");
    fs::create_dir_all(&ignored_logical_dir).expect("create skip_me");
    let ignored_logical_file = ignored_logical_dir.join("x.js");
    fs::write(&ignored_logical_file, "x").expect("write x.js");

    let ignored =
      FsWatcherIgnored::Paths(vec![to_str(&real_ignored), to_str(&ignored_logical_dir)]);

    tokio::time::sleep(Duration::from_millis(120)).await;
    let mut harness = WatchHarness::new(true, ignored);
    let logical_file = InternedPath::from(hop.join("a.js"));
    let logical_str = to_str(logical_file.as_path());
    let (mut rx, _) = harness
      .watch_set(
        vec![
          logical_file,
          InternedPath::from(ignored_logical_file.clone()),
        ],
        vec![],
        vec![],
        SystemTime::now(),
      )
      .await;

    let (file_ti, _) = harness.watcher.collect_time_info_entries();
    assert!(
      find_time_info(&file_ti, &to_str(&ignored_logical_file)).is_none(),
      "ignored logical path must not be registered: {file_ti:?}"
    );
    assert!(
      find_time_info(&file_ti, &to_str(&target_file)).is_none(),
      "ignored real target must not be watched: {file_ti:?}"
    );
    assert!(
      matches!(
        find_time_info(&file_ti, &to_str(&hop)),
        Some(TimeInfoEntry::Entry { .. })
      ),
      "unignored hop must remain watched: {file_ti:?}"
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    while rx.try_recv().is_ok() {}

    fs::write(&target_file, "v2").expect("write ignored real target");
    assert!(
      tokio::time::timeout(Duration::from_millis(350), rx.recv())
        .await
        .is_err(),
      "ignored real target edits must not trigger notifications"
    );

    fs::remove_file(&hop).expect("unlink hop");
    let batch = wait_for_batch(&mut rx, |b| b.deleted.contains(&logical_str)).await;
    assert!(batch.deleted.contains(&logical_str), "{batch:?}");

    harness.close().await;
  }

  #[tokio::test]
  #[ignore = "Milestone 2: follow_symlinks"]
  async fn top_level_directory_symlink_resolves_parent_dir_after_symlink() {
    let (_temp, root) = setup_fixture();
    fs::create_dir_all(root.join("real/deep")).expect("create real/deep");
    fs::create_dir_all(root.join("real/views")).expect("create real/views");
    fs::create_dir(root.join("views")).expect("create decoy views");
    let real = root.join("real/views/entry.js");
    let decoy = root.join("views/entry.js");
    fs::write(&real, "real").expect("write real");
    fs::write(&decoy, "decoy").expect("write decoy");

    let via = root.join("via");
    symlink("real/deep", &via).expect("symlink via");
    let context = root.join("context");
    symlink("via/../views", &context).expect("symlink context");
    assert_eq!(
      context
        .as_std_path()
        .canonicalize()
        .expect("canonicalize context")
        .assert_utf8(),
      root.join("real/views")
    );

    tokio::time::sleep(Duration::from_millis(120)).await;
    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let context_ip = InternedPath::from(context.clone());
    let context_str = to_str(context_ip.as_path());
    let (mut rx, _) = harness
      .watch_set(vec![], vec![context_ip], vec![], SystemTime::now())
      .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !harness
      .watcher
      .collect_time_info_entries()
      .0
      .iter()
      .any(|(k, _)| k.ends_with("/entry.js"))
    {
      assert!(
        tokio::time::Instant::now() < deadline,
        "initial scan did not finish"
      );
      tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    while rx.try_recv().is_ok() {}

    fs::write(&real, "real edit").expect("edit real");
    let batch = wait_for_batch(&mut rx, |b| b.changed.contains(&context_str)).await;
    assert!(batch.changed.contains(&context_str), "{batch:?}");

    fs::write(&decoy, "unrelated edit").expect("edit decoy");
    assert!(
      tokio::time::timeout(Duration::from_millis(350), rx.recv())
        .await
        .is_err(),
      "decoy edits must not notify context"
    );

    fs::remove_file(&via).expect("unlink via hop");
    let batch = wait_for_batch(&mut rx, |b| b.deleted.contains(&context_str)).await;
    assert!(batch.deleted.contains(&context_str), "{batch:?}");

    harness.close().await;
  }
}
