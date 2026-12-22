include!("watchpack_alignment_regressions.rs");

#[tokio::test]
async fn delayed_directory_replacement() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  let target = src.join("config");
  let stage = root.join("staged");
  let marker = root.join("ready.js");
  fs::create_dir_all(&target).expect("create initial target dir");
  fs::create_dir(&stage).expect("create staged dir");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&target);
  set_aged(&stage);
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = new_watcher(100, FsWatcherIgnored::None);
  watcher
    .watch(
      (
        [intern(&marker), intern(&target)].into_iter(),
        std::iter::empty(),
      ),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  // Allow any initial directory birthtime aggregate to flush before triggering the swap.
  sleep(Duration::from_millis(350)).await;
  wait_until(
    || {
      let (changed, deleted) = watcher.peek_aggregated();
      changed.is_empty() && deleted.is_empty()
    },
    "initial aggregate to settle",
  )
  .await;
  recorder.clear();

  fs::remove_dir(&target).expect("remove target dir");
  sleep(Duration::from_millis(25)).await;
  fs::rename(&stage, &target).expect("rename aged directory into target path");

  let target_str = target.as_str();
  let src_str = src.as_str();
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      (rec.agg_changed.iter().any(|p| p == target_str)
        || rec.agg_deleted.iter().any(|p| p == target_str))
        && rec.agg_changed.iter().any(|p| p == src_str)
    },
    "dir->dir replacement aggregated event with parent dir watched",
  )
  .await;

  let snap = recorder.snapshot_all();
  assert!(
    snap.agg_changed.iter().any(|p| p == target_str)
      && snap.agg_changed.iter().any(|p| p == src_str)
      && !snap.agg_deleted.iter().any(|p| p == target_str),
    "expected target and src aggregated as changed, got {snap:?}"
  );
  let mut target_raw: Vec<RecordedRawKind> = snap
    .raw_order
    .iter()
    .filter(|(p, _)| p == target_str)
    .map(|(_, kind)| *kind)
    .collect();
  target_raw.dedup();
  let expected_cycle = [
    RecordedRawKind::Remove,
    RecordedRawKind::ContextRemove,
    RecordedRawKind::Change,
  ];
  assert!(
    !target_raw.is_empty()
      && target_raw.len().is_multiple_of(expected_cycle.len())
      && target_raw
        .chunks_exact(expected_cycle.len())
        .all(|chunk| chunk == expected_cycle),
    "expected one or more Remove -> ContextRemove -> Change cycles, got {:?}",
    snap.raw_order
  );

  watcher.close().await.expect("close watcher");
}
