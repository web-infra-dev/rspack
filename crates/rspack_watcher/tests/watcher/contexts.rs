use super::*;

/// A file below a context reported changed while its mtime has not moved but
/// is still within the filesystem accuracy (a second write inside one
/// timestamp tick) is still a change, like watchpack: the context is notified.
#[test]
fn a_context_file_changed_within_the_accuracy_with_the_same_mtime_still_notifies_its_context() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inner");
  helper.file("sibling");
  // An mtime not yet past the filesystem accuracy: as if just written, so a
  // second event with it is a change watchpack keeps.
  let just_written = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
  set_modified(helper.join("ctx/inner"), just_written).unwrap();

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  helper.trigger_event("ctx/inner", rspack_watcher::FsEventKind::Change);
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });
}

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

/// A second change to a file below a context, with its mtime unchanged but
/// still within the filesystem accuracy, moves the file's safe time to the
/// later observation (watchpack's `setFileTime(..., initial = false,
/// ignoreWhenEqual = false)`), so a build that ran between the two changes
/// does not look fresh.
#[test]
fn collect_time_info_entries_restamps_a_context_file_changed_again_with_the_same_mtime() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inner");
  helper.file("sibling");
  // An mtime not yet past the filesystem accuracy: as if just written, so a
  // second event with it is a change watchpack keeps.
  let just_written = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
  set_modified(helper.join("ctx/inner"), just_written).unwrap();

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  let context = helper.join("ctx");

  helper.trigger_event("ctx/inner", rspack_watcher::FsEventKind::Change);
  wait_for_aggregated_ref(&rx, |batch| batch.changed_files.contains(context.as_str()));
  std::thread::sleep(std::time::Duration::from_millis(50));

  let second_at = now_millis();
  helper.trigger_event("ctx/inner", rspack_watcher::FsEventKind::Change);
  wait_for_aggregated_ref(&rx, |batch| batch.changed_files.contains(context.as_str()));

  let (file_timestamps, _) = helper.collect_time_info_entries();
  let inner = safe_time_of(helper.time_info_entry(&file_timestamps, "ctx/inner"));
  assert!(
    inner >= second_at,
    "safeTime {inner} must reach the second change at {second_at}"
  );
}

/// A missing dependency already on disk when the watch starts, with an mtime
/// older than the start (copied or renamed in, keeping its time), reads as
/// present: the initial scan records it even though it does not notify.
#[test]
fn collect_time_info_entries_records_a_missing_dependency_found_by_the_scan() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  helper.file("later");
  set_modified(
    helper.join("later"),
    std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
  )
  .unwrap();

  let _rx = helper.watch(e!(), e!(), f!("later"));
  std::thread::sleep(std::time::Duration::from_millis(300));

  let (file_timestamps, _) = helper.collect_time_info_entries();
  let later = helper.time_info_entry(&file_timestamps, "later");
  assert!(
    matches!(later, TimeInfoEntry::Entry { .. }),
    "present on disk, so not null: {later:?}"
  );
}

/// A directory above a registered file removed as a whole takes that file's
/// record along, though neither the directory nor its parent is registered.
#[test]
fn collect_time_info_entries_nulls_a_registered_file_whose_directory_is_removed() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("dir")).unwrap();
  helper.file("dir/a");
  helper.file("sibling");

  let _rx = helper.watch(f!("dir/a", "sibling"), e!(), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));

  std::fs::rename(helper.join("dir"), helper.join("dir.moved")).unwrap();
  helper.trigger_event("dir", rspack_watcher::FsEventKind::Remove);
  std::thread::sleep(std::time::Duration::from_millis(300));

  let (file_timestamps, _) = helper.collect_time_info_entries();
  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "dir/a"),
    TimeInfoEntry::Null
  );
}

/// A directory created in a context together with a file registered as a
/// missing dependency: when the directory's event is processed first, its
/// scan must not seed the file's record, or the file's own creation event is
/// deduplicated away and the missing dependency never reports appearing.
#[test]
fn a_missing_dependency_created_in_a_new_context_directory_still_reports() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("ctx"), f!("ctx/sub/dep"));
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  std::fs::create_dir_all(helper.join("ctx/sub")).unwrap();
  helper.file("ctx/sub/dep");
  helper.trigger_event("ctx/sub", rspack_watcher::FsEventKind::Create);
  helper.trigger_event("ctx/sub/dep", rspack_watcher::FsEventKind::Create);

  let dep = helper.join("ctx/sub/dep");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(dep.as_str())
  });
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

/// Without `followSymlinks`, a directory link created in a context after the
/// watch started is recorded as the link itself, like one found by the
/// initial scan; its target is not scanned.
#[cfg(unix)]
#[test]
fn collect_time_info_entries_does_not_follow_a_new_link_without_follow_symlinks() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  std::fs::create_dir_all(helper.join("outside")).unwrap();
  helper.file("outside/deep");
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  std::os::unix::fs::symlink(helper.join("outside"), helper.join("ctx/link")).unwrap();
  helper.trigger_event("ctx/link", rspack_watcher::FsEventKind::Create);
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });

  let (file_timestamps, _) = helper.collect_time_info_entries();
  assert!(
    !has_time_info_entry(&helper, &file_timestamps, "ctx/link/deep"),
    "the link's target is not scanned"
  );
  let link = helper.time_info_entry(&file_timestamps, "ctx/link");
  assert!(
    matches!(link, TimeInfoEntry::Entry { .. }),
    "the link itself is a file entry: {link:?}"
  );
}

/// A missing dependency found on disk by the scan with an mtime older than the
/// watch start is not notified by the scan; its own creation event, arriving
/// after, must still go through rather than be deduplicated by the scan's
/// record.
#[test]
fn a_missing_dependency_found_by_the_scan_still_reports_its_own_event() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  helper.file("later");
  set_modified(
    helper.join("later"),
    std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
  )
  .unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late
  // and take the baseline before the injected event.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(e!(), e!(), f!("later"));
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  helper.trigger_event("later", rspack_watcher::FsEventKind::Create);
  let later = helper.join("later");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(later.as_str())
  });
}

/// Watch `ctx` and `ctx/sub`, then let an event inside `ctx/sub` advance both
/// clocks; returns when that event happened.
fn watch_nested_contexts_after_an_event(helper: &mut helpers::TestHelper) -> u64 {
  std::fs::create_dir_all(helper.join("ctx/sub")).expect("create ctx/sub");
  helper.file("ctx/sub/inner");
  // An mtime not yet past the filesystem accuracy: as if just written, so a
  // second event with it is a change watchpack keeps.
  let just_written = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
  set_modified(helper.join("ctx/sub/inner"), just_written).expect("date ctx/sub/inner");
  let rx = helper.watch(e!(), f!("ctx", "ctx/sub"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  let event_at = now_millis();
  helper.trigger_event("ctx/sub/inner", rspack_watcher::FsEventKind::Change);
  wait_for_aggregated_ref(&rx, |_| true);
  event_at
}

/// With `ctx` and `ctx/sub` both registered, unregistering `ctx` keeps the
/// clock an event left on `ctx/sub`: it is still registered itself.
#[test]
fn unregistering_an_outer_context_keeps_a_registered_inner_ones_safe_time() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  let event_at = watch_nested_contexts_after_an_event(&mut helper);
  let _rx = helper.watch(
    e!(),
    (
      std::iter::empty(),
      vec![InternedPath::from("ctx")].into_iter(),
    ),
    e!(),
  );

  let (_, directory_timestamps) = helper.collect_time_info_entries();
  let sub = safe_time_of(helper.time_info_entry(&directory_timestamps, "ctx/sub"));
  assert!(
    sub >= event_at,
    "safeTime {sub} fell below the event at {event_at}"
  );
}

/// With `ctx` and `ctx/sub` both registered, unregistering `ctx/sub` keeps the
/// clock an event left on it: `ctx` still covers it.
#[test]
fn unregistering_an_inner_context_keeps_its_safe_time_while_covered() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  let event_at = watch_nested_contexts_after_an_event(&mut helper);
  let _rx = helper.watch(
    e!(),
    (
      std::iter::empty(),
      vec![InternedPath::from("ctx/sub")].into_iter(),
    ),
    e!(),
  );

  let (_, directory_timestamps) = helper.collect_time_info_entries();
  let sub = safe_time_of(helper.time_info_entry(&directory_timestamps, "ctx/sub"));
  assert!(
    sub >= event_at,
    "safeTime {sub} fell below the event at {event_at}"
  );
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

/// Without `followSymlinks`, a registered file that is a link below a context
/// is deduplicated by its target's mtime; indexing it for the context must not
/// overwrite that baseline with the link's own, or every repeated event reads
/// as a change.
#[cfg(unix)]
#[test]
fn a_registered_link_below_a_context_still_deduplicates_repeated_events() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/target");
  let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
  set_modified(helper.join("ctx/target"), an_hour_ago).unwrap();
  std::os::unix::fs::symlink(helper.join("ctx/target"), helper.join("ctx/link")).unwrap();

  let rx = helper.watch(f!("ctx/link"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  let half_an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(1800);
  set_modified(helper.join("ctx/target"), half_an_hour_ago).unwrap();
  helper.trigger_event("ctx/link", rspack_watcher::FsEventKind::Change);
  std::thread::sleep(std::time::Duration::from_millis(500));
  while rx.try_recv().is_ok() {}

  helper.trigger_event("ctx/link", rspack_watcher::FsEventKind::Change);
  let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
  while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
    if let Ok(helpers::Event::Aggregated(batch)) = rx.recv_timeout(remaining) {
      panic!("a repeated event with nothing changed was reported: {batch:?}");
    }
  }
}

/// Like watchpack's `setDirectory`, only a directory not seen before is
/// scanned: an event on a known one (e.g. a `chmod`) leaves its subtree alone.
#[test]
fn an_event_on_a_known_directory_does_not_rescan_it() {
  let (ignored, queried) = subscriptions::recording_ignored();
  let mut helper = h!(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
      ..Default::default()
    },
    ignored
  );
  std::fs::create_dir_all(helper.join("ctx/sub")).unwrap();
  helper.file("ctx/sub/inner");
  helper.file("sibling");

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  queried.lock().unwrap().clear();

  helper.trigger_event("ctx/sub", rspack_watcher::FsEventKind::Change);
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });

  let inner = helper.join("ctx/sub/inner");
  assert!(
    !queried
      .lock()
      .unwrap()
      .iter()
      .any(|path| path == inner.as_str()),
    "the known directory was scanned again"
  );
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

/// A scan waiting on the `ignored` predicate when the next watch cycle
/// unregisters its context does not, once it resumes, put back what that
/// cycle forgot.
#[test]
fn a_scan_resuming_after_its_context_is_unregistered_records_nothing() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };
  let blocked = Arc::new(AtomicBool::new(false));
  let release = Arc::new(AtomicBool::new(false));
  let moved_in = Arc::new(std::sync::Mutex::new(PathBuf::new()));
  let ignored = {
    let (blocked, release, moved_in) = (
      Arc::clone(&blocked),
      Arc::clone(&release),
      Arc::clone(&moved_in),
    );
    rspack_watcher::FsWatcherIgnored::Function(Arc::new(move |path: String| {
      let below_moved_in = {
        let moved_in = moved_in.lock().unwrap();
        let path = Path::new(&path);
        path != *moved_in && path.starts_with(&*moved_in)
      };
      let hold = below_moved_in && !blocked.swap(true, Ordering::SeqCst);
      let release = Arc::clone(&release);
      Box::pin(async move {
        while hold && !release.load(Ordering::SeqCst) {
          tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        false
      })
    }))
  };
  let mut helper = h!(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
      ..Default::default()
    },
    ignored
  );
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  std::fs::create_dir_all(helper.join("outside/moved")).unwrap();
  helper.file("outside/moved/a");
  helper.file("outside/moved/b");
  helper.file("sibling");
  *moved_in.lock().unwrap() = helper.join("ctx/moved");

  let _rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));

  std::fs::rename(helper.join("outside/moved"), helper.join("ctx/moved")).unwrap();
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  while !blocked.load(Ordering::SeqCst) {
    assert!(
      std::time::Instant::now() < deadline,
      "the scan never started"
    );
    std::thread::sleep(std::time::Duration::from_millis(10));
  }
  let _rx = helper.watch(
    e!(),
    (
      std::iter::empty(),
      vec![InternedPath::from("ctx")].into_iter(),
    ),
    e!(),
  );
  release.store(true, Ordering::SeqCst);
  std::thread::sleep(std::time::Duration::from_millis(300));

  let (file_timestamps, directory_timestamps) = helper.collect_time_info_entries();
  for path in ["ctx/moved", "ctx/moved/a", "ctx/moved/b"] {
    assert!(
      !has_time_info_entry(&helper, &file_timestamps, path)
        && !has_time_info_entry(&helper, &directory_timestamps, path),
      "{path} was recorded after its context was unregistered"
    );
  }
}

/// Like watchpack's scan (`setFileTime(.., ignoreWhenEqual)`), a scan that
/// finds a recorded file with another mtime records the new one.
#[test]
fn a_scan_updates_a_recorded_file_whose_mtime_moved_on() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };
  let hide = Arc::new(AtomicBool::new(false));
  let ignored = {
    let hide = Arc::clone(&hide);
    rspack_watcher::FsWatcherIgnored::Function(Arc::new(move |path: String| {
      let ignored = hide.load(Ordering::SeqCst) && path.ends_with("found");
      Box::pin(async move { ignored })
    }))
  };
  let mut helper = h!(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
      ..Default::default()
    },
    ignored
  );
  std::fs::create_dir_all(helper.join("ctx/sub")).unwrap();
  helper.file("ctx/sub/found");
  helper.file("sibling");

  let _rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));

  // The change event is dropped, so only a scan can see the new mtime.
  hide.store(true, Ordering::SeqCst);
  let moved_on = std::time::UNIX_EPOCH
    + std::time::Duration::from_millis(1_700_000_000_000)
    + std::time::Duration::from_micros(500);
  set_modified(helper.join("ctx/sub/found"), moved_on).unwrap();
  std::thread::sleep(std::time::Duration::from_millis(500));
  hide.store(false, Ordering::SeqCst);

  let _rx = helper.watch(
    e!(),
    (
      std::iter::empty(),
      vec![InternedPath::from("ctx")].into_iter(),
    ),
    e!(),
  );
  let _rx = helper.watch(e!(), f!("ctx/sub"), e!());
  let (file_timestamps, _) = helper.collect_time_info_entries();
  let TimeInfoEntry::Entry { timestamp, .. } =
    *helper.time_info_entry(&file_timestamps, "ctx/sub/found")
  else {
    panic!("ctx/sub/found is not a file entry");
  };
  assert_eq!(
    timestamp, 1_700_000_000_001,
    "the scan must round like Stats.mtime"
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
