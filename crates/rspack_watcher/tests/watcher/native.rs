use super::*;

/// A registered context moved away and moved back is scanned again: what it
/// contains is reported even though none of it produced its own event.
#[test]
fn collect_time_info_entries_rescans_a_context_that_reappears() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inner");
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  let context = helper.join("ctx");

  helper.tick(|| std::fs::rename(helper.join("ctx"), helper.join("ctx.away")).unwrap());
  wait_for_aggregated_ref(&rx, |batch| batch.deleted_files.contains(context.as_str()));
  helper.tick(|| std::fs::rename(helper.join("ctx.away"), helper.join("ctx")).unwrap());
  wait_for_aggregated_ref(&rx, |batch| batch.changed_files.contains(context.as_str()));

  let (file_timestamps, _) = helper.collect_time_info_entries();
  let inner = helper.time_info_entry(&file_timestamps, "ctx/inner");
  assert!(
    matches!(inner, TimeInfoEntry::Entry { .. }),
    "a file in the reappeared context is reported: {inner:?}"
  );
}

/// With `followSymlinks`, a context's scan descends into a symlinked
/// directory like watchpack does, and a link back up the tree does not loop.
#[cfg(unix)]
#[test]
fn collect_time_info_entries_follows_symlinked_directories_in_a_context() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    follow_symlinks: true,
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  std::fs::create_dir_all(helper.join("outside")).unwrap();
  helper.file("outside/deep");
  std::os::unix::fs::symlink(helper.join("outside"), helper.join("ctx/linked")).unwrap();
  std::os::unix::fs::symlink(helper.join("ctx"), helper.join("ctx/loop")).unwrap();

  let _rx = helper.watch(e!(), f!("ctx"), e!());
  let (file_timestamps, directory_timestamps) = helper.collect_time_info_entries();

  let deep = helper.time_info_entry(&file_timestamps, "ctx/linked/deep");
  assert!(
    matches!(deep, TimeInfoEntry::Entry { .. }),
    "a file behind the directory link is reported: {deep:?}"
  );
  let linked = helper.time_info_entry(&directory_timestamps, "ctx/linked");
  assert!(
    matches!(linked, TimeInfoEntry::OnlySafeTimeEntry { .. }),
    "the linked directory is a context: {linked:?}"
  );
}

/// With `followSymlinks`, two links in a context to one directory are two
/// aliases, not a loop: the files behind both are reported.
#[cfg(unix)]
#[test]
fn collect_time_info_entries_reports_every_alias_of_a_symlinked_directory() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    follow_symlinks: true,
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  std::fs::create_dir_all(helper.join("outside")).unwrap();
  helper.file("outside/deep");
  std::os::unix::fs::symlink(helper.join("outside"), helper.join("ctx/a")).unwrap();
  std::os::unix::fs::symlink(helper.join("outside"), helper.join("ctx/b")).unwrap();

  let _rx = helper.watch(e!(), f!("ctx"), e!());
  let (file_timestamps, _) = helper.collect_time_info_entries();

  for name in ["ctx/a/deep", "ctx/b/deep"] {
    let entry = helper.time_info_entry(&file_timestamps, name);
    assert!(
      matches!(entry, TimeInfoEntry::Entry { .. }),
      "{name} is reported: {entry:?}"
    );
  }
}

/// The build that folds the paused-period events in takes them: resuming does
/// not deliver them again as a batch of their own.
#[test]
fn take_aggregated_hands_the_paused_events_over_once() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  helper.file("a");

  let rx = watch!(helper, "a");
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  helper.pause();

  helper.tick(|| helper.file("a"));
  std::thread::sleep(std::time::Duration::from_millis(300));
  let edited = helper.join("a");
  let (changed, _) = helper.take_aggregated();
  assert!(changed.contains(edited.as_str()), "taken: {changed:?}");
  let (changed, deleted) = helper.take_aggregated();
  assert!(changed.is_empty() && deleted.is_empty(), "handed over once");

  let rx = helper.watch(e!(), e!(), e!());
  std::thread::sleep(std::time::Duration::from_millis(500));
  while let Ok(event) = rx.try_recv() {
    if let helpers::Event::Aggregated(batch) = event {
      assert!(
        !batch.changed_files.contains(edited.as_str()),
        "a taken event is not delivered again: {batch:?}"
      );
    }
  }
}

/// A context whose parent is moved away goes with it in one event: it reads as
/// null, and so does what its scan found, though neither had its own event.
#[test]
fn collect_time_info_entries_nulls_a_context_whose_parent_moved_away() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("parent/ctx")).unwrap();
  helper.file("parent/ctx/found");
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("parent/ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  let (file_timestamps, _) = helper.collect_time_info_entries();
  assert!(has_time_info_entry(
    &helper,
    &file_timestamps,
    "parent/ctx/found"
  ));

  helper.tick(|| std::fs::rename(helper.join("parent"), helper.join("parent.moved")).unwrap());
  std::thread::sleep(std::time::Duration::from_millis(500));

  let (file_timestamps, directory_timestamps) = helper.collect_time_info_entries();
  assert!(
    !has_time_info_entry(&helper, &file_timestamps, "parent/ctx/found"),
    "what the scan found went with the context"
  );
  assert_eq!(
    *helper.time_info_entry(&directory_timestamps, "parent/ctx"),
    TimeInfoEntry::Null,
    "the context went with its parent"
  );
}

/// With `ctx` and `ctx/sub` both registered, a removed `ctx/sub` that is then
/// unregistered is not reported by `ctx` as a directory still there, and when
/// a populated directory moves back in, `ctx` scans it like any new one.
#[test]
fn an_unregistered_inner_context_removed_before_is_new_again_to_its_outer_one() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx/sub")).unwrap();
  std::fs::create_dir_all(helper.join("outside/sub")).unwrap();
  helper.file("outside/sub/found");
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("ctx", "ctx/sub"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  helper.tick(|| std::fs::remove_dir(helper.join("ctx/sub")).unwrap());
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });
  let _rx = helper.watch(
    e!(),
    (
      std::iter::empty(),
      vec![InternedPath::from("ctx/sub")].into_iter(),
    ),
    e!(),
  );

  let (_, directory_timestamps) = helper.collect_time_info_entries();
  assert!(
    !has_time_info_entry(&helper, &directory_timestamps, "ctx/sub"),
    "the removed directory is reported as present"
  );

  std::fs::rename(helper.join("outside/sub"), helper.join("ctx/sub")).unwrap();
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  loop {
    let (file_timestamps, _) = helper.collect_time_info_entries();
    if has_time_info_entry(&helper, &file_timestamps, "ctx/sub/found") {
      break;
    }
    assert!(
      std::time::Instant::now() < deadline,
      "the directory moved back in was not scanned"
    );
    std::thread::sleep(std::time::Duration::from_millis(50));
  }
}

/// Poll until `name` has an entry in `fileTimestamps`, failing after `secs`.
fn wait_for_file_entry(helper: &helpers::TestHelper, name: &str, secs: u64) -> TimeInfoEntry {
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
  loop {
    let (file_timestamps, _) = helper.collect_time_info_entries();
    if has_time_info_entry(helper, &file_timestamps, name) {
      return helper.time_info_entry(&file_timestamps, name).clone();
    }
    assert!(
      std::time::Instant::now() < deadline,
      "{name} never reappeared"
    );
    std::thread::sleep(std::time::Duration::from_millis(50));
  }
}

/// A context whose parent is moved away and back comes back with it, though
/// only the parent has an event: it is scanned again.
#[test]
fn a_context_whose_parent_moved_back_is_scanned_again() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("parent/ctx")).unwrap();
  helper.file("parent/ctx/found");
  helper.file("sibling");

  let _rx = helper.watch(f!("sibling"), f!("parent/ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));

  helper.tick(|| std::fs::rename(helper.join("parent"), helper.join("parent.moved")).unwrap());
  std::thread::sleep(std::time::Duration::from_millis(500));
  let (file_timestamps, _) = helper.collect_time_info_entries();
  assert!(!has_time_info_entry(
    &helper,
    &file_timestamps,
    "parent/ctx/found"
  ));

  helper.tick(|| std::fs::rename(helper.join("parent.moved"), helper.join("parent")).unwrap());
  wait_for_file_entry(&helper, "parent/ctx/found", 3);
}

/// Like watchpack recovering a removed `DirectoryWatcher` with
/// `doScan(false)`, a context that comes back gives the files directly in it
/// the observation time: one changed while away may have kept its old mtime.
#[test]
fn a_context_that_comes_back_stamps_its_files_with_the_observed_time() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/found");
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  helper.tick(|| std::fs::rename(helper.join("ctx"), helper.join("ctx.moved")).unwrap());
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.deleted_files.contains(context.as_str())
  });
  let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
  set_modified(helper.join("ctx.moved/found"), an_hour_ago).unwrap();

  let restored_at = now_millis();
  std::fs::rename(helper.join("ctx.moved"), helper.join("ctx")).unwrap();
  let found = wait_for_file_entry(&helper, "ctx/found", 3);
  let safe_time = safe_time_of(&found);
  assert!(
    safe_time >= restored_at,
    "safeTime {safe_time} predates the restore at {restored_at}"
  );
}

#[test]
fn should_report_a_recreated_file_as_changed_only() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(1000),
    ..Default::default()
  });

  helper.file("a");

  let rx = watch!(helper, "a");

  helper.tick(|| {
    std::fs::remove_file(helper.join("a")).unwrap();
    helper.file("a");
  });

  let aggregate_events = c!();
  helper.collect_events(
    rx,
    |_, _| {},
    |changes, abort| {
      changes.assert_changed(helper.join("a"));
      assert!(
        !changes.deleted_files.contains(helper.join("a").as_str()),
        "A recreated file must not be reported as removed: {:?}",
        changes.deleted_files
      );
      add!(aggregate_events);
      *abort = true;
    },
  );
  assert!(load!(aggregate_events) > 0, "Expected an aggregated event");
}

/// Files and missing paths registered across many directories and then
/// unregistered leave the indexes over recorded and registered paths as they
/// were: they follow what is watched, not every path ever watched.
#[test]
fn unregistered_paths_leave_no_index_behind() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  helper.file("base");
  let _rx = helper.watch(f!("base"), e!(), e!());
  let baseline = helper.index_sizes();

  for round in 0..3 {
    let mut files = Vec::new();
    let mut missing = Vec::new();
    for dir in 0..5 {
      let dir = format!("churn/{round}/{dir}");
      std::fs::create_dir_all(helper.join(&dir)).unwrap();
      helper.file(&format!("{dir}/a.js"));
      // Older than the watch start, so the scan does not record it on its own.
      set_modified(
        helper.join(&format!("{dir}/a.js")),
        std::time::SystemTime::now() - std::time::Duration::from_secs(60),
      )
      .unwrap();
      files.push(InternedPath::from(helper.join(&format!("{dir}/a.js"))));
      missing.push(InternedPath::from(helper.join(&format!("{dir}/m.js"))));
    }
    let _rx = helper.watch(
      (files.clone().into_iter(), std::iter::empty()),
      e!(),
      (missing.clone().into_iter(), std::iter::empty()),
    );
    assert_ne!(
      helper.index_sizes(),
      baseline,
      "round {round} indexes its paths"
    );
    let _rx = helper.watch(
      (std::iter::empty(), files.into_iter()),
      e!(),
      (std::iter::empty(), missing.into_iter()),
    );
    assert_eq!(
      helper.index_sizes(),
      baseline,
      "round {round} leaves no index behind"
    );
  }
}
