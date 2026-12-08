#[cfg(unix)]
mod unix_top_level_follow_symlinks_regressions {
  use std::{
    fs,
    os::unix::fs::symlink,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
  };

  use rspack_paths::InternedPath;
  use rspack_util::fx_hash::FxHashSet;
  use rspack_watcher::{
    EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  };
  use tokio::sync::mpsc;

  #[derive(Debug, Default)]
  struct Batch {
    changed: FxHashSet<String>,
    deleted: FxHashSet<String>,
  }

  struct TestAggregate(mpsc::UnboundedSender<Batch>);

  impl EventAggregateHandler for TestAggregate {
    fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
      let _ = self.0.send(Batch { changed, deleted });
    }
  }

  struct RawNoop;

  impl EventHandler for RawNoop {}

  fn to_str(path: &Path) -> String {
    path
      .to_str()
      .map_or_else(|| path.to_string_lossy().into_owned(), str::to_owned)
  }

  async fn run_missing_alias_directory_case(
    directories: Vec<&Path>,
    missing: Vec<&Path>,
    start: SystemTime,
  ) -> Batch {
    let watcher = Arc::new(FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(30),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    ));
    let (agg_tx, mut agg_rx) = mpsc::unbounded_channel();

    watcher
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (
          directories.into_iter().map(InternedPath::from),
          std::iter::empty(),
        ),
        (
          missing.into_iter().map(InternedPath::from),
          std::iter::empty(),
        ),
        start,
        Box::new(TestAggregate(agg_tx)),
        Box::new(RawNoop),
      )
      .await;

    let mut combined = Batch::default();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(600);
    while tokio::time::Instant::now() < deadline {
      match tokio::time::timeout(Duration::from_millis(120), agg_rx.recv()).await {
        Ok(Some(batch)) => {
          combined.changed.extend(batch.changed);
          combined.deleted.extend(batch.deleted);
        }
        Ok(None) | Err(_) => break,
      }
    }

    watcher.close().await.expect("close watcher");
    combined
  }

  #[tokio::test]
  async fn missing_alias_does_not_mask_distinct_directory_initial_removal() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp.path().canonicalize().expect("canonicalize tempdir");
    let package = root.join("package");
    let alias = root.join("link");
    fs::create_dir(&package).expect("create package");
    symlink(&package, &alias).expect("symlink link -> package");

    let ctx = package.join("generated");
    let missing_alias = alias.join("generated");
    fs::create_dir(&ctx).expect("create package/generated");
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let start = SystemTime::now();
    fs::remove_dir(&ctx).expect("remove package/generated");

    let ctx_str = to_str(&ctx);
    let alias_str = to_str(&missing_alias);

    let alone = run_missing_alias_directory_case(vec![&ctx], vec![], start).await;
    assert!(
      alone.deleted.contains(&ctx_str),
      "explicit context alone must report initial removal: {alone:?}"
    );

    let with_missing_alias =
      run_missing_alias_directory_case(vec![&ctx], vec![&missing_alias], start).await;
    assert!(
      with_missing_alias.deleted.contains(&ctx_str),
      "distinct missing alias must not mask explicit context removal: {with_missing_alias:?}"
    );
    assert!(
      !with_missing_alias.deleted.contains(&alias_str),
      "missing alias itself must suppress its own initial removal: {with_missing_alias:?}"
    );

    let both_dirs_with_alias_missing =
      run_missing_alias_directory_case(vec![&ctx, &missing_alias], vec![&missing_alias], start)
        .await;
    assert!(
      both_dirs_with_alias_missing.deleted.contains(&ctx_str),
      "real context must still report removal when only alias dir is masked: {both_dirs_with_alias_missing:?}"
    );
    assert!(
      !both_dirs_with_alias_missing.deleted.contains(&alias_str),
      "alias dir masked by matching missing alias must stay silent: {both_dirs_with_alias_missing:?}"
    );

    let same_logical_missing =
      run_missing_alias_directory_case(vec![&ctx], vec![&ctx], start).await;
    assert!(
      !same_logical_missing.deleted.contains(&ctx_str),
      "same logical missing must still suppress matching directory removal: {same_logical_missing:?}"
    );
  }

  #[tokio::test]
  async fn batch_unsubscribe_shared_directory_symlink_keeps_remaining_subscriber_active() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp.path().canonicalize().expect("canonicalize tempdir");
    let real = root.join("package");
    let alias = root.join("workspace-package");
    fs::create_dir(&real).expect("create package");
    symlink(&real, &alias).expect("symlink workspace-package -> package");

    let count = 2048usize;
    let mut alias_files = Vec::with_capacity(count);
    for idx in 0..count {
      fs::write(real.join(format!("{idx}.js")), "0").expect("write shared file");
      alias_files.push(InternedPath::from(alias.join(format!("{idx}.js"))));
    }
    tokio::time::sleep(Duration::from_millis(120)).await;

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(30),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let (agg_tx, mut agg_rx) = mpsc::unbounded_channel();
    watcher
      .watch(
        (alias_files.iter().cloned(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(TestAggregate(agg_tx.clone())),
        Box::new(RawNoop),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while agg_rx.try_recv().is_ok() {}

    let removed_tail = alias_files[1..].to_vec();
    watcher
      .watch(
        (std::iter::empty(), removed_tail.into_iter()),
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(TestAggregate(agg_tx.clone())),
        Box::new(RawNoop),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    while agg_rx.try_recv().is_ok() {}

    fs::write(real.join("1.js"), "1").expect("edit unsubscribed file");
    assert!(
      tokio::time::timeout(Duration::from_millis(300), agg_rx.recv())
        .await
        .is_err(),
      "unsubscribed shared symlink file must not notify"
    );

    let kept_logical = to_str(&alias.join("0.js"));
    fs::write(real.join("0.js"), "1").expect("edit kept file");
    let mut got_kept = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
      match tokio::time::timeout(Duration::from_millis(300), agg_rx.recv()).await {
        Ok(Some(batch)) if batch.changed.contains(&kept_logical) => {
          got_kept = true;
          break;
        }
        Ok(Some(_)) => {}
        Ok(None) | Err(_) => break,
      }
    }
    assert!(
      got_kept,
      "kept subscriber must continue receiving changes after batch unsubscribe"
    );

    watcher
      .watch(
        (std::iter::empty(), std::iter::once(alias_files[0].clone())),
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(TestAggregate(agg_tx)),
        Box::new(RawNoop),
      )
      .await;
    assert_eq!(
      rspack_watcher::testing::watcher_counts(&watcher),
      (0, (0, 0))
    );

    watcher.close().await.expect("close watcher");
  }
}
