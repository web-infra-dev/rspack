use super::*;

/// An `ignored` predicate that records every path it is asked about, to see
/// what a scan visited.
pub(super) fn recording_ignored() -> (
  rspack_watcher::FsWatcherIgnored,
  std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
  let queried = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
  let log = std::sync::Arc::clone(&queried);
  let ignored = rspack_watcher::FsWatcherIgnored::Function(std::sync::Arc::new(move |path| {
    log.lock().expect("queried paths poisoned").push(path);
    Box::pin(async { false })
  }));
  (ignored, queried)
}

/// Like watchpack's initial scan (`checkStartTime`), a newly registered
/// context reports a file that changed since the watch's start time: no event
/// will come for a change made before the watch was active.
#[test]
fn a_new_context_reports_a_file_changed_since_the_start_time() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/edited");
  let after_start = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
  set_modified(helper.join("ctx/edited"), after_start).unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(e!(), f!("ctx"), e!());
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });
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

/// With `followSymlinks`, watchpack only descends into a link to a directory
/// elsewhere: a dangling link, a link into its own directory, and a link back
/// above itself are each recorded as an entry of their own.
#[cfg(unix)]
#[test]
fn collect_time_info_entries_records_links_it_does_not_follow_as_entries() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    follow_symlinks: true,
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx/dir")).unwrap();
  helper.file("ctx/dir/inside");
  std::os::unix::fs::symlink(helper.join("ctx/gone"), helper.join("ctx/dangling")).unwrap();
  std::os::unix::fs::symlink(helper.join("ctx/dir"), helper.join("ctx/sibling")).unwrap();
  std::os::unix::fs::symlink(helper.join("ctx"), helper.join("ctx/loop")).unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let _rx = helper.watch(e!(), f!("ctx"), e!());
  let (file_timestamps, _) = helper.collect_time_info_entries();

  for name in ["ctx/dangling", "ctx/sibling", "ctx/loop"] {
    let entry = has_time_info_entry(&helper, &file_timestamps, name)
      .then(|| helper.time_info_entry(&file_timestamps, name));
    assert!(
      matches!(entry, Some(TimeInfoEntry::Entry { .. })),
      "{name} is recorded as an entry of its own: {entry:?}"
    );
  }
  assert!(
    !has_time_info_entry(&helper, &file_timestamps, "ctx/sibling/inside"),
    "a link into its own directory is not descended"
  );
}

/// Like watchpack's `setFileTime`, an event on a file below a context whose
/// mtime has not moved and is past the filesystem accuracy changed nothing but
/// attributes (an xattr, a `chmod`): it is dropped, and the file keeps its
/// safe time.
#[test]
fn an_attribute_only_event_on_a_context_file_is_dropped() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/old");
  helper.file("sibling");
  let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
  set_modified(helper.join("ctx/old"), an_hour_ago).unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}
  let (file_timestamps, _) = helper.collect_time_info_entries();
  let before = safe_time_of(helper.time_info_entry(&file_timestamps, "ctx/old"));

  helper.trigger_event("ctx/old", rspack_watcher::FsEventKind::Change);
  let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
  while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
    if let Ok(helpers::Event::Aggregated(batch)) = rx.recv_timeout(remaining) {
      panic!("an attribute-only event was reported: {batch:?}");
    }
  }
  let (file_timestamps, _) = helper.collect_time_info_entries();
  let after = safe_time_of(helper.time_info_entry(&file_timestamps, "ctx/old"));
  assert_eq!(after, before, "the attribute-only event restamped the file");
}

/// The same, with the real timing: the file changed after the start time but
/// before the watch, longer ago than the filesystem accuracy. The scan's own
/// record carries that mtime, so the reported change must not be taken for
/// an attribute-only event.
#[test]
fn a_new_context_reports_a_file_changed_between_the_start_time_and_the_watch() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/edited");
  let now = std::time::SystemTime::now();
  set_modified(
    helper.join("ctx/edited"),
    now - std::time::Duration::from_secs(2),
  )
  .unwrap();
  // The directory itself predates the start: only the file changed since.
  set_modified(helper.join("ctx"), now - std::time::Duration::from_secs(60)).unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch_since(
    e!(),
    f!("ctx"),
    e!(),
    now - std::time::Duration::from_secs(5),
  );
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });
}

/// A removal reported for a path that is back on disk (unlinked and
/// re-created) is reported by the path's final state, like watchpack's lstat
/// on each event: changed, not deleted.
#[test]
fn a_removal_of_a_path_back_on_disk_is_reported_as_a_change() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  helper.file("a");

  let rx = helper.watch(f!("a"), e!(), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  helper.trigger_event("a", rspack_watcher::FsEventKind::Remove);
  let a = helper.join("a");
  wait_for_aggregated(&helper, rx, |batch| {
    assert!(
      !batch.deleted_files.contains(a.as_str()),
      "a path still on disk was reported as deleted: {batch:?}"
    );
    batch.changed_files.contains(a.as_str())
  });
}

/// A file that is both registered and below a registered context is
/// deduplicated by its baseline only: once that judged its event a change, the
/// attribute-only check for context files must not compare against the record
/// the baseline check just wrote, or every edit to it would be dropped.
#[test]
fn an_edit_to_a_registered_file_below_a_context_is_reported() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/f");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("ctx/f"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  // A new mtime already past the filesystem accuracy when the event is
  // processed, like a copy that keeps its source's time (`cp -p`).
  set_modified(
    helper.join("ctx/f"),
    std::time::SystemTime::now() - std::time::Duration::from_secs(10),
  )
  .unwrap();
  helper.trigger_event("ctx/f", rspack_watcher::FsEventKind::Change);
  let f = helper.join("ctx/f");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(f.as_str())
  });
}

/// Like watchpack's initial scan (`setDirectory(.., initial)` checks the
/// directory's birthtime against the start time), a new context reports a
/// directory created since the start time, even an empty one whose parent's
/// mtime says nothing.
#[test]
fn a_new_context_reports_a_directory_created_since_the_start_time() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  let now = std::time::SystemTime::now();
  std::fs::create_dir_all(helper.join("ctx/created")).unwrap();
  // The context itself predates the start: only its new subdirectory does not.
  set_modified(helper.join("ctx"), now - std::time::Duration::from_secs(60)).unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch_since(
    e!(),
    f!("ctx"),
    e!(),
    now - std::time::Duration::from_secs(5),
  );
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });
}

/// Like watchpack, whose live events `lstat` the path and take a link for a
/// file, a link created in a context after the watch started is recorded as
/// itself even with `followSymlinks`: a link back to its own context is not
/// descended.
#[cfg(unix)]
#[test]
fn a_link_created_after_the_watch_is_recorded_as_itself_with_follow_symlinks() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    follow_symlinks: true,
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inside");
  helper.file("sibling");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  while rx.try_recv().is_ok() {}

  std::os::unix::fs::symlink(helper.join("ctx"), helper.join("ctx/loop")).unwrap();
  helper.trigger_event("ctx/loop", rspack_watcher::FsEventKind::Create);
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });

  let (file_timestamps, directory_timestamps) = helper.collect_time_info_entries();
  assert!(
    !has_time_info_entry(&helper, &file_timestamps, "ctx/loop/inside"),
    "the link is not descended"
  );
  assert!(
    !has_time_info_entry(&helper, &directory_timestamps, "ctx/loop"),
    "the link is not a context"
  );
  let link = helper.time_info_entry(&file_timestamps, "ctx/loop");
  assert!(
    matches!(link, TimeInfoEntry::Entry { .. }),
    "the link itself is a file entry: {link:?}"
  );
}

/// The scan's removal of a registered file goes through the same queue as live
/// events and ends as the file's state when it is processed, like watchpack's
/// lstat on each event: a file back on disk by then is a change, never a
/// removal that would override the change reported for it.
#[test]
fn a_scanned_removal_of_a_file_back_on_disk_is_reported_as_a_change() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };
  let blocking = Arc::new(AtomicBool::new(false));
  let release = Arc::new(AtomicBool::new(false));
  let ignored = {
    let (blocking, release) = (Arc::clone(&blocking), Arc::clone(&release));
    rspack_watcher::FsWatcherIgnored::Function(Arc::new(move |path: String| {
      let hold = path.ends_with("blocker");
      if hold {
        blocking.store(true, Ordering::SeqCst);
      }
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
  helper.file("sibling");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  // Hold the event queue, so the scan's removal waits behind this event.
  helper.trigger_event("blocker", rspack_watcher::FsEventKind::Change);
  while !blocking.load(Ordering::SeqCst) {
    std::thread::sleep(std::time::Duration::from_millis(10));
  }
  let rx = helper.watch(f!("restored.js", "sibling"), e!(), e!());
  // Give the scan time to queue its removal.
  std::thread::sleep(std::time::Duration::from_millis(300));
  helper.file("restored.js");
  release.store(true, Ordering::SeqCst);

  let restored = helper.join("restored.js");
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  loop {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    match rx.recv_timeout(remaining) {
      Ok(helpers::Event::Aggregated(batch)) => {
        assert!(
          !batch.deleted_files.contains(restored.as_str()),
          "a file back on disk is not reported removed: {batch:?}"
        );
        if batch.changed_files.contains(restored.as_str()) {
          return;
        }
      }
      Ok(_) => {}
      Err(_) => panic!("no aggregated change for the restored file"),
    }
  }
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

/// A registered file the scan finds gone is also a change to the context
/// above it, like a live removal: rspack invalidates a context module only by
/// the paths reported, where webpack also checks its context timestamps.
#[test]
fn a_registered_file_the_scan_finds_gone_changes_its_context() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  set_modified(
    helper.join("ctx"),
    std::time::SystemTime::now() - std::time::Duration::from_secs(60),
  )
  .unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("ctx/gone.js"), f!("ctx"), e!());
  let gone = helper.join("ctx/gone.js");
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.deleted_files.contains(gone.as_str()) && batch.changed_files.contains(context.as_str())
  });
}

/// A file the context scan found changed was already checked against
/// `ignored` by the scan; reporting it does not ask again.
#[test]
fn a_scanned_change_is_checked_against_ignored_once() {
  let (ignored, queried) = recording_ignored();
  let mut helper = h!(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
      ..Default::default()
    },
    ignored
  );
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/new.js");
  set_modified(
    helper.join("ctx"),
    std::time::SystemTime::now() - std::time::Duration::from_secs(60),
  )
  .unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch_since(
    e!(),
    f!("ctx"),
    e!(),
    std::time::SystemTime::now() - std::time::Duration::from_secs(5),
  );
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });

  let file = helper.join("ctx/new.js");
  let queries = queried
    .lock()
    .unwrap()
    .iter()
    .filter(|path| path.as_str() == file.as_str())
    .count();
  assert_eq!(
    queries, 1,
    "the scanned file is checked against ignored once"
  );
}

/// With `followSymlinks`, watchpack records a link to a file with the link's
/// own mtime: a link made since the start time is a change even when the file
/// it points to is old.
#[cfg(unix)]
#[test]
fn a_new_link_to_an_old_file_is_a_change_with_follow_symlinks() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    follow_symlinks: true,
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  std::fs::create_dir_all(helper.join("outside")).unwrap();
  helper.file("outside/old.js");
  let a_minute_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
  set_modified(helper.join("outside/old.js"), a_minute_ago).unwrap();
  std::os::unix::fs::symlink(helper.join("outside/old.js"), helper.join("ctx/link.js")).unwrap();
  set_modified(helper.join("ctx"), a_minute_ago).unwrap();
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch_since(
    e!(),
    f!("ctx"),
    e!(),
    std::time::SystemTime::now() - std::time::Duration::from_secs(5),
  );
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(context.as_str())
  });
}

/// A removal below a registered context that arrives after the context's own
/// removal does not report the context, gone by then, as changed.
#[test]
fn a_removal_arriving_after_its_context_is_gone_reports_the_context_removed() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/a.js");
  helper.file("sibling");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("ctx/a.js", "sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  std::fs::remove_dir_all(helper.join("ctx")).unwrap();
  // Let the removal's own events be delivered first.
  std::thread::sleep(std::time::Duration::from_millis(1000));
  while rx.try_recv().is_ok() {}

  helper.trigger_event("ctx", rspack_watcher::FsEventKind::Remove);
  helper.trigger_event("ctx/a.js", rspack_watcher::FsEventKind::Remove);
  let file = helper.join("ctx/a.js");
  let context = helper.join("ctx");
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  loop {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    match rx.recv_timeout(remaining) {
      Ok(helpers::Event::Aggregated(batch)) => {
        assert!(
          !batch.changed_files.contains(context.as_str()),
          "the gone context is not changed: {batch:?}"
        );
        if batch.deleted_files.contains(file.as_str()) {
          return;
        }
      }
      Ok(_) => {}
      Err(_) => panic!("no aggregated removal for the file"),
    }
  }
}

/// Like watchpack's `lstat`, a registered dangling link is on disk: the scan
/// does not take it for gone, and reports nothing for it when it is older
/// than the start time.
#[cfg(unix)]
#[test]
fn a_registered_dangling_link_older_than_the_start_is_not_reported() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::os::unix::fs::symlink(helper.join("nowhere"), helper.join("link.js")).unwrap();
  helper.file("sibling");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("link.js", "sibling"), e!(), e!());
  let link = helper.join("link.js");
  let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
  while let Ok(event) =
    rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
  {
    if let helpers::Event::Aggregated(batch) = event {
      assert!(
        !batch.changed_files.contains(link.as_str())
          && !batch.deleted_files.contains(link.as_str()),
        "the dangling link is reported: {batch:?}"
      );
    }
  }
}

/// Like watchpack's `readdir` of a registered directory, a registered context
/// that is a dangling link is gone to the scan, which reports it (as the
/// link's own event would), matching the `null` its time info reads.
#[cfg(unix)]
#[test]
fn a_registered_context_that_is_a_dangling_link_is_reported() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::os::unix::fs::symlink(helper.join("nowhere"), helper.join("ctx")).unwrap();
  helper.file("sibling");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.deleted_files.contains(context.as_str()) || batch.changed_files.contains(context.as_str())
  });
}

/// A registered context found gone through an event below it, with no event
/// of its own, reads as removed in the time info too: its records go with the
/// removal reported for it.
#[test]
fn a_context_found_gone_through_an_event_below_it_reads_as_absent() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };
  let hide = Arc::new(AtomicBool::new(false));
  let ignored = {
    let hide = Arc::clone(&hide);
    rspack_watcher::FsWatcherIgnored::Function(Arc::new(move |path: String| {
      let ignored = hide.load(Ordering::SeqCst) && path.ends_with("/ctx");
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
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/a.js");
  helper.file("sibling");
  // Let the setup's own writes age out, so FSEvents cannot deliver them late.
  std::thread::sleep(std::time::Duration::from_millis(1000));

  let rx = helper.watch(f!("ctx/a.js", "sibling"), f!("ctx"), e!());
  std::thread::sleep(std::time::Duration::from_millis(300));
  // The context's own removal event never arrives.
  hide.store(true, Ordering::SeqCst);
  std::fs::remove_dir_all(helper.join("ctx")).unwrap();
  helper.trigger_event("ctx/a.js", rspack_watcher::FsEventKind::Remove);
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.deleted_files.contains(context.as_str())
  });

  let (_, directory_timestamps) = helper.collect_time_info_entries();
  let entry = helper.time_info_entry(&directory_timestamps, "ctx");
  assert!(
    matches!(entry, TimeInfoEntry::Null),
    "the gone context reads as absent: {entry:?}"
  );
}
