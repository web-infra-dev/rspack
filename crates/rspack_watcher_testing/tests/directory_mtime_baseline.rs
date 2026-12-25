#[allow(dead_code)]
mod accuracy;

use std::{
  fs,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use accuracy::set_modified;
use notify::{
  Event, EventKind,
  event::{CreateKind, MetadataKind, ModifyKind, RemoveKind},
};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{FsEventKind, TimeInfoEntry, testing::DirectoryAnalyzer};

fn notify(analyzer: &DirectoryAnalyzer, path: &InternedPath, kind: EventKind) {
  analyzer.on_native_event(Event::new(kind).add_path(path.as_std_path().to_owned()));
}

async fn next_events(analyzer: &mut DirectoryAnalyzer) -> Vec<(InternedPath, FsEventKind)> {
  tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("expected a watcher event")
}

fn old_mtime() -> SystemTime {
  UNIX_EPOCH + Duration::from_secs(1_600_000_000)
}

async fn scanned_directory() -> (
  tempfile::TempDir,
  DirectoryAnalyzer,
  InternedPath,
  InternedPath,
) {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = InternedPath::from(root.join("optional"));
  let marker = InternedPath::from(root.join("marker.js"));
  fs::create_dir(dir.as_path()).expect("create optional directory");
  set_modified(&dir, old_mtime());
  let analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![marker.clone()], vec![]),
      Default::default(),
      (vec![dir.clone()], vec![]),
    )
    .await
    .expect("register missing directory");
  // The initial scan should not report a change, even on filesystems with a recent birthtime.
  analyzer.scan(SystemTime::now() + Duration::from_secs(60));
  analyzer
    .update(Default::default(), Default::default(), Default::default())
    .await
    .expect("finish initial scan");
  let (files, _) = analyzer.collect_time_info_entries();
  assert!(
    files
      .iter()
      .any(|(p, e)| p == dir.as_str() && *e == TimeInfoEntry::ExistenceOnlyTimeEntry)
  );

  (tmp, analyzer, dir, marker)
}

#[tokio::test]
async fn missing_directory_only_reports_observed_existence_changes() {
  let (_tmp, mut analyzer, dir, marker) = scanned_directory().await;
  let create = EventKind::Create(CreateKind::Folder);
  let metadata = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any));
  notify(&analyzer, &dir, create);
  notify(&analyzer, &dir, metadata);
  // The analyzer processes the marker after the preceding entry stats.
  fs::write(marker.as_path(), "ready").expect("write marker");
  notify(&analyzer, &marker, EventKind::Create(CreateKind::File));
  assert_eq!(
    next_events(&mut analyzer).await,
    [(marker.clone(), FsEventKind::Create)]
  );

  let updated = old_mtime() + Duration::from_secs(60);
  set_modified(&dir, updated);
  notify(&analyzer, &dir, metadata);
  fs::remove_file(marker.as_path()).expect("remove marker");
  notify(&analyzer, &marker, EventKind::Remove(RemoveKind::File));
  assert_eq!(
    next_events(&mut analyzer).await,
    [(marker, FsEventKind::Remove)]
  );

  fs::remove_dir(dir.as_path()).expect("remove directory");
  notify(&analyzer, &dir, EventKind::Remove(RemoveKind::Folder));
  assert_eq!(
    next_events(&mut analyzer).await,
    [(dir.clone(), FsEventKind::Remove)]
  );

  fs::create_dir(dir.as_path()).expect("recreate directory");
  set_modified(&dir, updated);
  notify(&analyzer, &dir, create);
  assert_eq!(
    next_events(&mut analyzer).await,
    [(dir, FsEventKind::Create)]
  );
}

#[tokio::test]
async fn first_injected_change_survives_the_scan_and_establishes_the_live_baseline() {
  let (_tmp, mut analyzer, dir, marker) = scanned_directory().await;
  analyzer.on_scanned_change(&dir);
  analyzer.on_scanned_change(&dir);
  fs::write(marker.as_path(), "ready").expect("write marker");
  analyzer.on_scanned_change(&marker);
  assert_eq!(
    next_events(&mut analyzer).await,
    [(dir, FsEventKind::Change)]
  );
  assert_eq!(
    next_events(&mut analyzer).await,
    [(marker, FsEventKind::Change)]
  );
}

#[cfg(unix)]
#[tokio::test]
async fn rename_over_an_existing_missing_directory_stays_silent() {
  use notify::event::RenameMode;

  for mode in [RenameMode::To, RenameMode::Both, RenameMode::Any] {
    let (_tmp, mut analyzer, dir, marker) = scanned_directory().await;
    let stage = InternedPath::from(dir.with_file_name("stage"));
    fs::create_dir(stage.as_path()).expect("create replacement");
    set_modified(&stage, old_mtime());
    fs::rename(stage.as_path(), dir.as_path()).expect("replace without removing the destination");

    let mut rename = Event::new(EventKind::Modify(ModifyKind::Name(mode)));
    if mode == RenameMode::Both {
      rename = rename.add_path(stage.as_std_path().to_owned());
    }
    analyzer.on_native_event(rename.add_path(dir.as_std_path().to_owned()));
    notify(
      &analyzer,
      &dir,
      EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
    );
    fs::write(marker.as_path(), "ready").expect("write marker");
    notify(&analyzer, &marker, EventKind::Create(CreateKind::File));
    assert_eq!(
      next_events(&mut analyzer).await,
      [(marker, FsEventKind::Create)],
      "{mode:?}"
    );
  }
}

#[tokio::test]
async fn ignored_native_event_does_not_consume_the_first_injected_change() {
  let (_tmp, mut analyzer, dir, marker) = scanned_directory().await;
  notify(&analyzer, &dir, EventKind::Create(CreateKind::Folder));
  fs::write(marker.as_path(), "ready").expect("write marker");
  notify(&analyzer, &marker, EventKind::Create(CreateKind::File));
  assert_eq!(
    next_events(&mut analyzer).await,
    [(marker, FsEventKind::Create)]
  );
  analyzer.on_scanned_change(&dir);
  assert_eq!(
    next_events(&mut analyzer).await,
    [(dir, FsEventKind::Change)]
  );
}

#[tokio::test]
async fn existing_directory_metadata_still_notifies_the_parent_context() {
  let (_tmp, mut analyzer, dir, _marker) = scanned_directory().await;
  let parent = InternedPath::from(dir.parent().expect("parent directory"));
  analyzer
    .register_and_scan_context(parent.clone(), SystemTime::now() + Duration::from_secs(60))
    .await
    .expect("watch parent context");
  set_modified(&dir, old_mtime() + Duration::from_secs(60));
  notify(
    &analyzer,
    &dir,
    EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
  );
  assert_eq!(
    next_events(&mut analyzer).await,
    [(parent, FsEventKind::Change)]
  );
}

#[tokio::test]
async fn delayed_remove_and_create_stay_silent_if_the_directory_is_still_present() {
  let (_tmp, mut analyzer, dir, marker) = scanned_directory().await;
  fs::remove_dir(dir.as_path()).expect("remove directory");
  fs::create_dir(dir.as_path()).expect("recreate before the first stat");
  set_modified(&dir, old_mtime());
  notify(&analyzer, &dir, EventKind::Remove(RemoveKind::Folder));
  notify(&analyzer, &dir, EventKind::Create(CreateKind::Folder));
  fs::write(marker.as_path(), "ready").expect("write marker");
  notify(&analyzer, &marker, EventKind::Create(CreateKind::File));
  assert_eq!(
    next_events(&mut analyzer).await,
    [(marker, FsEventKind::Create)]
  );
}
