use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::Utf8Path;
use rspack_watcher::{FsEventKind, FsWatcherIgnored, TimeInfoEntry};
use tokio::sync::Notify;

use super::fixture::Fixture;

fn before_setup() -> SystemTime {
  SystemTime::now() - Duration::from_secs(5)
}

fn old() -> SystemTime {
  SystemTime::now() - Duration::from_secs(60)
}

#[tokio::test]
async fn a_scanned_change_is_checked_against_ignored_once() {
  let queries = Arc::new(AtomicUsize::new(0));
  let count = Arc::clone(&queries);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    if Utf8Path::new(&path).ends_with("ctx/new.js") {
      count.fetch_add(1, Ordering::SeqCst);
    }
    Box::pin(async { false })
  }));
  let mut project = Fixture::with_options(false, ignored);
  project.file("ctx/new.js");
  project.set_modified("ctx", old());
  project
    .watch_since(&[], &["ctx"], &[], before_setup())
    .await;
  project.changed("ctx").await;
  assert_eq!(queries.load(Ordering::SeqCst), 1);
}

// Stop the event filter or a scan on a specific path, without blocking watch registration.
fn gate(suffix: &'static str) -> (FsWatcherIgnored, Arc<Notify>, Arc<Notify>) {
  let entered = Arc::new(Notify::new());
  let resume = Arc::new(Notify::new());
  let ignored = {
    let entered = Arc::clone(&entered);
    let resume = Arc::clone(&resume);
    FsWatcherIgnored::Function(Arc::new(move |path| {
      let hold = Utf8Path::new(&path).ends_with(suffix);
      let entered = Arc::clone(&entered);
      let resume = Arc::clone(&resume);
      Box::pin(async move {
        if hold {
          entered.notify_one();
          resume.notified().await;
        }
        false
      })
    }))
  };
  (ignored, entered, resume)
}

#[tokio::test]
async fn a_scanned_removal_of_a_file_back_on_disk_is_reported_as_a_change() {
  let (ignored, entered, resume) = gate("blocker");
  let mut project = Fixture::with_options(false, ignored);
  project.file("sibling");
  project.set_modified("sibling", old());

  project.inject("blocker", FsEventKind::Change);
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("event filter blocked");
  // watch() returns after the scan has queued the removal behind the blocker.
  project
    .watch_since(&["restored.js", "sibling"], &[], &[], before_setup())
    .await;
  project.file("restored.js");
  resume.notify_one();
  let batch = project.batch().await;
  let path = project.path("restored.js");
  assert!(batch.changed.contains(path.as_str()));
  assert!(!batch.removed.contains(path.as_str()));
}

#[tokio::test]
async fn a_scan_resuming_after_its_context_is_unregistered_records_nothing() {
  let (ignored, entered, resume) = gate("ctx/moved/a");
  let mut project = Fixture::with_options(false, ignored);
  project.mkdir("ctx");
  project.file("outside/moved/a");
  project.file("outside/moved/b");
  project.watch(&[], &["ctx"], &["marker"]).await;
  fs::rename(project.path("outside/moved"), project.path("ctx/moved")).expect("move into context");
  project.inject("ctx/moved", FsEventKind::Create);
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("scan blocked");
  project.unwatch_dir("ctx").await;
  resume.notify_one();
  project.expect_only_marker().await;
  for name in ["ctx/moved", "ctx/moved/a", "ctx/moved/b"] {
    assert_eq!(project.file_time(name), None, "file record for {name}");
    assert_eq!(
      project.directory_time(name),
      None,
      "directory record for {name}"
    );
  }
}

#[tokio::test]
async fn a_scan_updates_a_recorded_file_whose_mtime_moved_on() {
  let project = Fixture::new();
  project.file("ctx/sub/found");
  project.watch(&[], &["ctx"], &[]).await;
  // Leave the edit unreported. Only the next scan can observe the updated mtime.
  let moved_on = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000) + Duration::from_micros(500);
  project.set_modified("ctx/sub/found", moved_on);
  project.unwatch_dir("ctx").await;
  project.watch(&[], &["ctx/sub"], &[]).await;
  assert!(matches!(
    project.file_time("ctx/sub/found"),
    Some(TimeInfoEntry::Entry {
      timestamp: 1_700_000_000_001,
      ..
    })
  ));
}

#[tokio::test]
async fn a_registered_file_the_scan_finds_gone_changes_its_context() {
  let mut project = Fixture::new();
  project.mkdir("ctx");
  project.set_modified("ctx", old());
  project
    .watch_since(&["ctx/gone.js"], &["ctx"], &[], before_setup())
    .await;
  let batch = project.batch().await;
  assert!(batch.removed.contains(project.path("ctx/gone.js").as_str()));
  assert!(batch.changed.contains(project.path("ctx").as_str()));
}

#[tokio::test]
async fn a_new_context_reports_a_file_changed_since_the_start_time() {
  let mut project = Fixture::new();
  project.file("ctx/edited");
  project.set_modified("ctx/edited", SystemTime::now() + Duration::from_secs(60));
  project.set_modified("ctx", old());
  project
    .watch_since(&[], &["ctx"], &[], SystemTime::now())
    .await;
  project.changed("ctx").await;
}

#[tokio::test]
async fn a_new_context_reports_a_file_changed_between_the_start_time_and_the_watch() {
  let mut project = Fixture::new();
  project.file("ctx/edited");
  let now = SystemTime::now();
  project.set_modified("ctx/edited", now - Duration::from_secs(3));
  project.set_modified("ctx", old());
  project
    .watch_since(&[], &["ctx"], &[], now - Duration::from_secs(5))
    .await;
  project.changed("ctx").await;
}

#[tokio::test]
async fn a_new_context_reports_a_directory_created_since_the_start_time() {
  let mut project = Fixture::new();
  project.mkdir("ctx/created");
  project.set_modified("ctx", old());
  project
    .watch_since(&[], &["ctx"], &[], before_setup())
    .await;
  project.changed("ctx").await;
}

#[tokio::test]
async fn collect_time_info_entries_records_a_missing_dependency_found_by_the_scan() {
  let project = Fixture::new();
  project.file("later");
  project.set_modified("later", old());
  project
    .watch_since(&[], &[], &["later"], SystemTime::now())
    .await;
  assert!(matches!(
    project.file_time("later"),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_link_to_an_old_file_is_a_change_with_follow_symlinks() {
  let mut project = Fixture::with_options(true, FsWatcherIgnored::None);
  project.mkdir("ctx");
  project.file("outside/old.js");
  project.set_modified("outside/old.js", old());
  project.symlink("outside/old.js", "ctx/link.js");
  project.set_modified("ctx", old());
  project
    .watch_since(&[], &["ctx"], &[], before_setup())
    .await;
  project.changed("ctx").await;
}

#[cfg(unix)]
#[tokio::test]
async fn collect_time_info_entries_records_links_it_does_not_follow_as_entries() {
  let project = Fixture::with_options(true, FsWatcherIgnored::None);
  project.file("ctx/dir/inside");
  project.symlink("ctx/gone", "ctx/dangling");
  project.symlink("ctx/dir", "ctx/sibling");
  project.symlink("ctx", "ctx/loop");
  project.watch(&[], &["ctx"], &[]).await;
  for name in ["ctx/dangling", "ctx/sibling", "ctx/loop"] {
    assert!(
      matches!(project.file_time(name), Some(TimeInfoEntry::Entry { .. })),
      "{name}"
    );
  }
  assert_eq!(project.file_time("ctx/sibling/inside"), None);
}

#[cfg(unix)]
#[tokio::test]
async fn a_registered_dangling_link_older_than_the_start_is_not_reported() {
  let mut project = Fixture::new();
  project.symlink("nowhere", "link.js");
  project.watch(&["link.js"], &[], &["marker"]).await;
  project.expect_only_marker().await;
  assert!(matches!(
    project.file_time("link.js"),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[cfg(unix)]
#[tokio::test]
async fn a_registered_context_that_is_a_dangling_link_is_reported() {
  let mut project = Fixture::new();
  project.symlink("nowhere", "ctx");
  project
    .watch_since(&[], &["ctx"], &[], before_setup())
    .await;
  let batch = project.batch().await;
  let ctx = project.path("ctx");
  assert!(batch.changed.contains(ctx.as_str()) || batch.removed.contains(ctx.as_str()));
}
