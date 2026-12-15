use super::*;

#[tokio::test]
async fn initial_tree_scan_waits_for_recovery_to_populate_the_snapshot() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve root")
    .assert_utf8();
  let file = root.join("pages/route.js");
  write_with_mtime(&file, "route", SystemTime::now());
  let (ignored, entered, gate) = pause_once_on(root.join("pages"));
  let _release = ReleaseOnDrop(Arc::clone(&gate));
  let harness = Arc::new(ScanHarness::new(ignored, false));
  let delta = harness
    .update(
      Default::default(),
      (vec![intern(&root)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("subscribe context");

  let recovery = {
    let harness = Arc::clone(&harness);
    let dir = intern(&root);
    tokio::spawn(async move { harness.scan_directory_tree(vec![dir], false, None).await })
  };
  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("recovery starts before the initial scan");

  let initial = harness.scan_directory_tree(delta.dirs_to_scan, true, None);
  tokio::pin!(initial);
  tokio::select! {
    biased;
    _ = &mut initial => panic!("initial scan returned during recovery: {:?}", harness.collect_time_info_entries()),
    _ = std::future::ready(()) => gate.release(),
  }
  tokio::time::timeout(Duration::from_secs(5), initial)
    .await
    .expect("initial scan completes");
  let (files, _) = harness.collect_time_info_entries();
  assert!(
    matches!(find_entry(&files, &file), Some(TimeInfoEntry::Entry { .. })),
    "{files:?}"
  );
  recovery.await.expect("recovery completes");
}

#[tokio::test]
async fn initial_tree_scan_descends_into_a_child_discovered_by_a_live_event() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve root")
    .assert_utf8();
  let child = root.join("pages");
  let file = child.join("route.js");
  let start = SystemTime::now();
  write_with_mtime(&file, "route", start);
  let (ignored, entered, gate) = pause_once_on(child.clone());
  let _release = ReleaseOnDrop(Arc::clone(&gate));
  let harness = Arc::new(ScanHarness::new(ignored, false));
  let delta = harness
    .update(
      Default::default(),
      (vec![intern(&root)], vec![]),
      Default::default(),
      start,
    )
    .await
    .expect("subscribe context");
  let initial = {
    let harness = Arc::clone(&harness);
    tokio::spawn(async move {
      harness
        .scan_directory_tree(delta.dirs_to_scan, true, None)
        .await
    })
  };
  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("initial scan reaches child");
  assert!(harness.record_discovered_directory(&intern(&child), start, Some(start), false));
  gate.release();
  tokio::time::timeout(Duration::from_secs(5), initial)
    .await
    .expect("initial scan completes")
    .expect("join initial scan");
  let (files, _) = harness.collect_time_info_entries();
  assert!(
    matches!(find_entry(&files, &file), Some(TimeInfoEntry::Entry { .. })),
    "{files:?}"
  );
}

#[cfg(unix)]
#[tokio::test]
async fn initial_tree_scan_follows_a_directory_link_reported_during_the_scan() {
  use notify::{Event, EventKind, event::CreateKind};
  use rspack_watcher::testing::DirectoryAnalyzer;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve root")
    .assert_utf8();
  let ctx = root.join("ctx");
  let link = ctx.join("link");
  fs::create_dir(&ctx).expect("create context");
  write_with_mtime(&root.join("outside/deep"), "deep", SystemTime::now());
  std::os::unix::fs::symlink(root.join("outside"), &link).expect("link directory");

  let (ignored, entered, gate) = pause_once_on(link.clone());
  let _release = ReleaseOnDrop(Arc::clone(&gate));
  let analyzer = DirectoryAnalyzer::with_options(ignored, true);
  let scan = analyzer.register_and_scan_context(intern(&ctx), SystemTime::now());
  let report_link = async {
    entered.wait().await;
    analyzer.on_native_event(
      Event::new(EventKind::Create(CreateKind::Any)).add_path(link.as_std_path().to_path_buf()),
    );
    while find_entry(&analyzer.collect_time_info_entries().0, &link).is_none() {
      tokio::task::yield_now().await;
    }
    gate.release();
  };
  tokio::time::timeout(Duration::from_secs(5), async {
    let (result, ()) = tokio::join!(scan, report_link);
    result.expect("initial scan");
  })
  .await
  .expect("scan and live event complete");
  let (files, _) = analyzer.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &link.join("deep")),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "{files:?}"
  );
}
