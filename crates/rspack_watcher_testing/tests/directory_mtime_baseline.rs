#[allow(dead_code)]
mod accuracy;
mod directory_fixture;

use std::{
  fs,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use accuracy::set_modified;
use directory_fixture::{Fixture, scan_start};
use notify::{
  Event, EventKind,
  event::{CreateKind, MetadataKind, ModifyKind, RemoveKind},
};
use rspack_paths::InternedPath;
use rspack_watcher::{
  FsEventKind::{self, Change, Create, Remove},
  TimeInfoEntry,
};

const CREATE_DIR: EventKind = EventKind::Create(CreateKind::Folder);
const REMOVE_DIR: EventKind = EventKind::Remove(RemoveKind::Folder);
const METADATA: EventKind = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any));

fn old_mtime() -> SystemTime {
  UNIX_EPOCH + Duration::from_secs(1_600_000_000)
}

async fn scanned_directory() -> Fixture {
  let f = Fixture::new("optional");
  set_modified(&f.dir, old_mtime());
  f.watch(&[&f.marker], &[], &[&f.dir]).await;
  let (files, _) = f.analyzer.collect_time_info_entries();
  assert!(
    files
      .iter()
      .any(|(p, e)| p == f.dir.as_str() && *e == TimeInfoEntry::ExistenceOnlyTimeEntry)
  );
  f
}

impl Fixture {
  async fn watch_parent(&self) {
    self
      .analyzer
      .register_and_scan_context(self.parent.clone(), scan_start())
      .await
      .expect("watch parent");
  }

  fn replace_directory(&self) {
    fs::remove_dir_all(&self.dir).expect("remove directory");
    fs::create_dir(&self.dir).expect("recreate before delivering removal");
    set_modified(&self.dir, old_mtime());
    self.notify(&self.dir, REMOVE_DIR);
    self.notify(&self.dir, CREATE_DIR);
  }

  async fn next(&mut self) -> Vec<(InternedPath, FsEventKind)> {
    self.next_batch().await.dependencies
  }

  async fn assert_silent(&mut self) {
    self.send_marker();
    assert_eq!(self.next().await, [(self.marker.clone(), Create)]);
  }
}

#[tokio::test]
async fn missing_directory_only_reports_observed_existence_changes() {
  let mut f = scanned_directory().await;
  f.notify(&f.dir, CREATE_DIR);
  f.notify(&f.dir, METADATA);
  f.assert_silent().await;

  let updated = old_mtime() + Duration::from_secs(60);
  set_modified(&f.dir, updated);
  f.notify(&f.dir, METADATA);
  fs::remove_file(&f.marker).expect("remove marker");
  f.notify(&f.marker, EventKind::Remove(RemoveKind::File));
  assert_eq!(f.next().await, [(f.marker.clone(), Remove)]);

  fs::remove_dir(&f.dir).expect("remove directory");
  f.notify(&f.dir, REMOVE_DIR);
  assert_eq!(f.next().await, [(f.dir.clone(), Remove)]);

  fs::create_dir(&f.dir).expect("recreate directory");
  set_modified(&f.dir, updated);
  f.notify(&f.dir, CREATE_DIR);
  assert_eq!(f.next().await, [(f.dir, Create)]);
}

#[tokio::test]
async fn first_injected_change_survives_the_scan_and_establishes_the_live_baseline() {
  let mut f = scanned_directory().await;
  f.analyzer.on_scanned_change(&f.dir);
  f.analyzer.on_scanned_change(&f.dir);
  fs::write(&f.marker, "ready").expect("write marker");
  f.analyzer.on_scanned_change(&f.marker);
  assert_eq!(f.next().await, [(f.dir.clone(), Change)]);
  assert_eq!(f.next().await, [(f.marker, Change)]);
}

#[cfg(unix)]
#[tokio::test]
async fn rename_over_an_existing_missing_directory_stays_silent() {
  use notify::event::RenameMode;

  for mode in [RenameMode::To, RenameMode::Both, RenameMode::Any] {
    let mut f = scanned_directory().await;
    let stage = InternedPath::from(f.parent.join("stage"));
    fs::create_dir(&stage).expect("create replacement");
    set_modified(&stage, old_mtime());
    fs::rename(&stage, &f.dir).expect("replace directory");

    let mut rename = Event::new(EventKind::Modify(ModifyKind::Name(mode)));
    if mode == RenameMode::Both {
      rename = rename.add_path(stage.as_std_path().to_owned());
    }
    f.analyzer
      .on_native_event(rename.add_path(f.dir.as_std_path().to_owned()));
    f.notify(&f.dir, METADATA);
    f.send_marker();
    assert_eq!(f.next().await, [(f.marker, Create)], "{mode:?}");
  }
}

#[tokio::test]
async fn ignored_native_event_does_not_consume_the_first_injected_change() {
  let mut f = scanned_directory().await;
  f.notify(&f.dir, CREATE_DIR);
  f.assert_silent().await;
  f.analyzer.on_scanned_change(&f.dir);
  assert_eq!(f.next().await, [(f.dir.clone(), Change)]);
}

#[tokio::test]
async fn existing_directory_metadata_still_notifies_the_parent_context() {
  let mut f = scanned_directory().await;
  f.watch_parent().await;
  set_modified(&f.dir, old_mtime() + Duration::from_secs(60));
  f.notify(&f.dir, METADATA);
  assert_eq!(f.next().await, [(f.parent, Change)]);
}

#[tokio::test]
async fn delayed_remove_and_create_stay_silent_if_the_directory_is_still_present() {
  let mut f = scanned_directory().await;
  f.replace_directory();
  f.assert_silent().await;
}

#[tokio::test]
async fn delayed_directory_removal_keeps_the_missing_entry_under_a_parent_context() {
  let mut f = scanned_directory().await;
  f.watch_parent().await;
  f.replace_directory();
  f.send_marker();

  let mut notified_parent = false;
  loop {
    let events = f.next().await;
    assert!(!events.iter().any(|(path, _)| path == &f.dir), "{events:?}");
    if events.iter().any(|(path, _)| path == &f.marker) {
      break;
    }
    notified_parent |= events.contains(&(f.parent.clone(), Change));
  }
  assert!(notified_parent);
}

#[tokio::test]
async fn replaced_directory_rescans_its_files_without_invalidating_the_missing_entry() {
  let mut f = scanned_directory().await;
  let file = InternedPath::from(f.dir.join("leaf.js"));
  fs::write(&file, "old").expect("write leaf");
  set_modified(&file, old_mtime());
  set_modified(&f.dir, old_mtime());
  f.watch(&[&file], &[], &[]).await;
  f.replace_directory();
  f.send_marker();

  let mut removed = false;
  let mut reached_marker = false;
  while !removed || !reached_marker {
    let events = f.next().await;
    assert!(!events.iter().any(|(path, _)| path == &f.dir), "{events:?}");
    removed |= events.contains(&(file.clone(), Remove));
    reached_marker |= events.contains(&(f.marker.clone(), Create));
  }

  fs::write(&file, "new").expect("recreate leaf");
  set_modified(&file, old_mtime());
  f.notify(&file, EventKind::Create(CreateKind::File));
  assert_eq!(f.next().await, [(file, Create)]);
}

#[tokio::test]
async fn observed_removal_notifies_missing_and_a_watched_leaf_recovers() {
  let mut f = scanned_directory().await;
  let file = InternedPath::from(f.dir.join("leaf.js"));
  f.watch(&[&file], &[&f.parent], &[]).await;

  fs::remove_dir(&f.dir).expect("remove directory");
  f.notify(&f.dir, REMOVE_DIR);
  let removed = f.next().await;
  assert!(removed.contains(&(f.dir.clone(), Remove)), "{removed:?}");
  assert!(removed.contains(&(f.parent.clone(), Change)), "{removed:?}");

  fs::create_dir(&f.dir).expect("recreate directory");
  set_modified(&f.dir, old_mtime());
  f.notify(&f.dir, CREATE_DIR);
  let created = f.next().await;
  assert!(created.contains(&(f.dir.clone(), Create)), "{created:?}");

  fs::write(&file, "new").expect("write leaf");
  f.notify(&file, EventKind::Create(CreateKind::File));
  let changed = f.next().await;
  assert!(changed.iter().any(|(path, _)| path == &file), "{changed:?}");
  assert!(
    !changed.iter().any(|(path, _)| path == &f.dir),
    "{changed:?}"
  );
}
