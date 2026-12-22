#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, SystemTime},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, ModifyKind, RemoveKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn a_broken_context_link_cannot_keep_a_lexically_matching_target() {
  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target = root.join("file");
  let link = ctx.join("link");
  let next = root.join("next");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&target, "before").expect("write target");
  symlink("../file", &link).expect("create working link");
  symlink("../missing/../file", &next).expect("stage broken link");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  let target = InternedPath::from(target);
  analyzer
    .register_and_scan_context(InternedPath::from(ctx), SystemTime::now())
    .await
    .expect("scan context");
  assert_eq!(
    analyzer.context_link_aliases(&target),
    [InternedPath::from(&link)]
  );

  fs::rename(next, &link).expect("replace link");
  assert!(!link.exists());
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
      .add_path(link.into_std_path_buf()),
  );
  tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("replacement event");
  assert!(analyzer.context_link_aliases(&target).is_empty());
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn a_rescan_reports_target_loss_before_detaching_the_link() {
  check_rescan(false).await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn a_rescan_detaches_the_link_without_repeating_a_reported_target_loss() {
  check_rescan(true).await;
}

async fn check_rescan(report_removal: bool) {
  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target = root.join("file");
  let link = ctx.join("link");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&target, "before").expect("write target");
  symlink("file", root.join("hop")).expect("create intermediate link");
  symlink("../hop", &link).expect("create context link");
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .register_and_scan_context(InternedPath::from(&ctx), SystemTime::now())
    .await
    .expect("scan context");
  let target_path = InternedPath::from(&target);
  assert_eq!(
    analyzer.context_link_aliases(&target_path),
    [InternedPath::from(&link)]
  );
  fs::remove_file(&target).expect("remove target");
  let change = (InternedPath::from(&link), FsEventKind::Change);
  if report_removal {
    let remove =
      Event::new(EventKind::Remove(RemoveKind::File)).add_path(target.clone().into_std_path_buf());
    analyzer.on_native_event(remove.clone());
    analyzer.on_native_event(remove);
    let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
      .await
      .expect("target removal");
    assert_eq!(batch.raw, std::slice::from_ref(&change));
    assert_eq!(
      analyzer.context_link_aliases(&target_path),
      [InternedPath::from(&link)]
    );
  }
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::Folder)).add_path(ctx.clone().into_std_path_buf()),
  );
  let rescan = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("context rescan");
  let mut expected = vec![(InternedPath::from(&ctx), FsEventKind::Create)];
  if !report_removal {
    expected.push(change);
  }
  assert_eq!(rescan.raw, expected);
  assert!(analyzer.context_link_aliases(&target_path).is_empty());

  fs::write(&target, "after").expect("recreate target");
  let marker = ctx.join("marker");
  fs::write(&marker, "done").expect("write marker");
  for path in [target, marker.clone()] {
    analyzer.on_native_event(
      Event::new(EventKind::Create(CreateKind::File)).add_path(path.into_std_path_buf()),
    );
  }
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("marker event");
  assert_eq!(
    batch.raw,
    [(InternedPath::from(marker), FsEventKind::Create)]
  );
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn rename_reports_a_regular_file_replacing_a_dangling_link_with_the_same_mtime() {
  check_link_replacement(false).await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn rescan_reports_a_regular_file_replacing_a_dangling_link_with_the_same_mtime() {
  check_link_replacement(true).await;
}

async fn check_link_replacement(rescan: bool) {
  use notify::event::DataChange;

  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target = root.join("file");
  let link = ctx.join("link");
  let staged = root.join("staged");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&target, "before").expect("write target");
  symlink("../file", &link).expect("create context link");
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .register_and_scan_context(InternedPath::from(&ctx), SystemTime::now())
    .await
    .expect("scan context");

  let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  for (path, contents) in [(&target, "edited"), (&staged, "replacement")] {
    fs::write(path, contents).expect("write file");
    fs::File::open(path)
      .expect("open file")
      .set_modified(old)
      .expect("set old mtime");
  }
  let mut expect_target_change = async |kind| {
    analyzer.on_native_event(Event::new(kind).add_path(target.clone().into_std_path_buf()));
    let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
      .await
      .expect("target change");
    assert_eq!(
      batch.raw,
      [(InternedPath::from(&link), FsEventKind::Change)]
    );
  };
  expect_target_change(EventKind::Modify(ModifyKind::Data(DataChange::Content))).await;
  fs::remove_file(&target).expect("remove target");
  expect_target_change(EventKind::Remove(RemoveKind::File)).await;

  fs::rename(staged, &link).expect("replace link with regular file");
  let (event, expected) = if rescan {
    (
      Event::new(EventKind::Create(CreateKind::Folder)).add_path(ctx.clone().into_std_path_buf()),
      FsEventKind::Change,
    )
  } else {
    (
      Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
        .add_path(link.clone().into_std_path_buf()),
      FsEventKind::Create,
    )
  };
  analyzer.on_native_event(event);
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("replacement event");
  assert!(
    batch.raw.contains(&(InternedPath::from(link), expected)),
    "{:?}",
    batch.raw
  );
  assert!(
    batch
      .dependencies
      .contains(&(InternedPath::from(ctx), FsEventKind::Change))
  );
  assert!(
    analyzer
      .context_link_aliases(&InternedPath::from(target))
      .is_empty()
  );
}
