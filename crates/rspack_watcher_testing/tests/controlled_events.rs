#[path = "controlled_events/fixture.rs"]
mod fixture;

use std::{
  fs,
  time::{Duration, SystemTime},
};

use fixture::Fixture;
use rspack_watcher::{FsEventKind, TimeInfoEntry, testing::directory_scan_id};

#[tokio::test]
async fn an_event_on_a_known_directory_does_not_rescan_it() {
  let mut project = Fixture::new();
  project.file("ctx/sub/inner");
  project.file("sibling");
  project.watch(&["sibling"], &["ctx"], &[]).await;
  let dir = project.intern("ctx/sub");
  let before = directory_scan_id(&project.watcher, &dir).expect("initial subdirectory scan");

  project.inject("ctx/sub", FsEventKind::Change);
  project.changed("ctx").await;
  assert_eq!(directory_scan_id(&project.watcher, &dir), Some(before));
}

#[tokio::test]
async fn a_context_file_changed_within_the_accuracy_with_the_same_mtime_still_notifies_its_context()
{
  let mut project = Fixture::new();
  project.file("ctx/inner");
  project.set_modified("ctx/inner", SystemTime::now() + Duration::from_secs(60));
  project.watch(&[], &["ctx"], &[]).await;

  project.inject("ctx/inner", FsEventKind::Change);
  project.changed("ctx").await;
}

#[tokio::test]
async fn collect_time_info_entries_restamps_a_context_file_changed_again_with_the_same_mtime() {
  let mut project = Fixture::new();
  project.file("ctx/inner");
  project.set_modified("ctx/inner", SystemTime::now() + Duration::from_secs(60));
  project.watch(&[], &["ctx"], &[]).await;

  project.inject("ctx/inner", FsEventKind::Change);
  project.changed("ctx").await;
  let first = project.file_safe_time("ctx/inner");
  tokio::time::timeout(Duration::from_secs(5), async {
    while rspack_util::time::current_time() <= first {
      tokio::task::yield_now().await;
    }
  })
  .await
  .expect("clock did not advance");
  let second_at = rspack_util::time::current_time();
  project.inject("ctx/inner", FsEventKind::Change);
  project.changed("ctx").await;
  let second = project.file_safe_time("ctx/inner");
  assert!(
    second >= second_at && second > first,
    "{first} -> {second} at {second_at}"
  );
}

#[tokio::test]
async fn collect_time_info_entries_nulls_a_registered_file_whose_directory_is_removed() {
  let mut project = Fixture::new();
  project.file("dir/a");
  project.file("sibling");
  project.watch(&["dir/a", "sibling"], &[], &[]).await;
  fs::rename(project.path("dir"), project.path("dir.moved")).expect("move directory");
  project.inject("dir", FsEventKind::Remove);
  assert!(
    project
      .batch()
      .await
      .removed
      .contains(project.path("dir/a").as_str())
  );
  assert_eq!(project.file_time("dir/a"), Some(TimeInfoEntry::Null));
}

#[tokio::test]
async fn a_missing_dependency_created_in_a_new_context_directory_still_reports() {
  let mut project = Fixture::new();
  project.mkdir("ctx");
  project.watch(&[], &["ctx"], &["ctx/sub/dep"]).await;
  project.file("ctx/sub/dep");
  project.inject("ctx/sub", FsEventKind::Create);
  project.changed("ctx").await;
  project.inject("ctx/sub/dep", FsEventKind::Create);
  project.changed("ctx/sub/dep").await;
}

#[tokio::test]
async fn a_missing_dependency_found_by_the_scan_still_reports_its_own_event() {
  let mut project = Fixture::new();
  project.file("later");
  project.set_modified("later", SystemTime::now() - Duration::from_secs(3600));
  project.watch(&[], &[], &["later"]).await;
  project.inject("later", FsEventKind::Create);
  project.changed("later").await;
}

async fn check_nested_context_clock(unregister: &str) {
  let mut project = Fixture::new();
  project.file("ctx/sub/inner");
  project.set_modified("ctx/sub/inner", SystemTime::now() + Duration::from_secs(60));
  project.watch(&[], &["ctx", "ctx/sub"], &[]).await;
  let event_at = rspack_util::time::current_time();
  project.inject("ctx/sub/inner", FsEventKind::Change);
  let batch = project.batch().await;
  for dir in ["ctx", "ctx/sub"] {
    assert!(batch.changed.contains(project.path(dir).as_str()));
  }
  project.unwatch_dir(unregister).await;
  let Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) = project.directory_time("ctx/sub")
  else {
    panic!("inner context lost its time entry");
  };
  assert!(
    safe_time >= event_at,
    "safe time {safe_time} predates {event_at}"
  );
}

#[tokio::test]
async fn unregistering_an_outer_context_keeps_a_registered_inner_ones_safe_time() {
  check_nested_context_clock("ctx").await;
}

#[tokio::test]
async fn unregistering_an_inner_context_keeps_its_safe_time_while_covered() {
  check_nested_context_clock("ctx/sub").await;
}

#[tokio::test]
async fn an_attribute_only_event_on_a_context_file_is_dropped() {
  let mut project = Fixture::new();
  project.file("ctx/old");
  project.set_modified("ctx/old", SystemTime::now() - Duration::from_secs(3600));
  project.watch(&[], &["ctx"], &["marker"]).await;
  let before = project.file_safe_time("ctx/old");
  project.inject("ctx/old", FsEventKind::Change);
  project.expect_only_marker().await;
  assert_eq!(project.file_safe_time("ctx/old"), before);
}

#[tokio::test]
async fn a_removal_of_a_path_back_on_disk_is_reported_as_a_change() {
  let mut project = Fixture::new();
  project.file("a");
  project.watch(&["a"], &[], &[]).await;
  project.inject("a", FsEventKind::Remove);
  let batch = project.batch().await;
  let path = project.path("a");
  assert!(!batch.removed.contains(path.as_str()));
  assert!(batch.changed.contains(path.as_str()));
}

#[tokio::test]
async fn an_edit_to_a_registered_file_below_a_context_is_reported() {
  let mut project = Fixture::new();
  project.file("ctx/f");
  project.watch(&["ctx/f"], &["ctx"], &[]).await;
  // A copy can preserve a modification time older than the accuracy window.
  project.set_modified("ctx/f", SystemTime::now() - Duration::from_secs(10));
  project.inject("ctx/f", FsEventKind::Change);
  project.changed("ctx/f").await;
}

#[tokio::test]
async fn a_removal_arriving_after_its_context_is_gone_reports_the_context_removed() {
  let mut project = Fixture::new();
  project.file("ctx/a.js");
  project.watch(&["ctx/a.js"], &["ctx"], &[]).await;
  fs::remove_dir_all(project.path("ctx")).expect("remove context");
  project.inject("ctx", FsEventKind::Remove);
  let ctx = project.path("ctx");
  assert!(project.batch().await.removed.contains(ctx.as_str()));

  project.inject("ctx/a.js", FsEventKind::Remove);
  let batch = project.batch().await;
  assert!(batch.removed.contains(project.path("ctx/a.js").as_str()));
  assert!(!batch.changed.contains(ctx.as_str()));
}

#[tokio::test]
async fn a_context_found_gone_through_an_event_below_it_reads_as_absent() {
  let mut project = Fixture::new();
  project.file("ctx/a.js");
  project.watch(&["ctx/a.js"], &["ctx"], &[]).await;
  fs::remove_dir_all(project.path("ctx")).expect("remove context");
  // Only the child's removal arrives.
  project.inject("ctx/a.js", FsEventKind::Remove);
  assert!(
    project
      .batch()
      .await
      .removed
      .contains(project.path("ctx").as_str())
  );
  assert_eq!(project.directory_time("ctx"), Some(TimeInfoEntry::Null));
}

#[cfg(unix)]
#[tokio::test]
async fn a_registered_link_below_a_context_still_deduplicates_repeated_events() {
  let mut project = Fixture::new();
  project.file("ctx/target");
  let now = SystemTime::now();
  project.set_modified("ctx/target", now - Duration::from_secs(3600));
  project.symlink("ctx/target", "ctx/link");
  project.watch(&["ctx/link"], &["ctx"], &["marker"]).await;

  project.set_modified("ctx/target", now - Duration::from_secs(1800));
  project.inject("ctx/link", FsEventKind::Change);
  project.changed("ctx/link").await;
  project.inject("ctx/link", FsEventKind::Change);
  project.expect_only_marker().await;
}

#[cfg(unix)]
#[tokio::test]
async fn collect_time_info_entries_does_not_follow_a_new_link_without_follow_symlinks() {
  let mut project = Fixture::new();
  project.mkdir("ctx");
  project.file("outside/deep");
  project.watch(&[], &["ctx"], &[]).await;
  project.symlink("outside", "ctx/link");
  project.inject("ctx/link", FsEventKind::Create);
  project.changed("ctx").await;
  assert_eq!(project.file_time("ctx/link/deep"), None);
  assert!(matches!(
    project.file_time("ctx/link"),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_created_after_the_watch_is_recorded_as_itself_with_follow_symlinks() {
  let mut project = Fixture::with_options(true, Default::default());
  project.file("ctx/inside");
  project.watch(&[], &["ctx"], &[]).await;
  project.symlink("ctx", "ctx/loop");
  project.inject("ctx/loop", FsEventKind::Create);
  project.changed("ctx").await;
  assert_eq!(project.file_time("ctx/loop/inside"), None);
  assert_eq!(project.directory_time("ctx/loop"), None);
  assert!(matches!(
    project.file_time("ctx/loop"),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[path = "controlled_events/scans.rs"]
mod scans;
