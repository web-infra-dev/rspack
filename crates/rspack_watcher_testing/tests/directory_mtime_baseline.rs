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
  EventKind,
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

async fn watch_missing_directory() -> Fixture {
  let f = Fixture::new("optional");
  set_modified(&f.dir, old_mtime());
  f.watch(&[&f.marker], &[], &[&f.dir]).await;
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

  // A subtree scan may report the removed file before or after the marker.
  async fn assert_no_missing_until_marker(
    &mut self,
    mut pending: Vec<(InternedPath, FsEventKind)>,
  ) {
    self.send_marker();
    pending.push((self.marker.clone(), Create));
    while !pending.is_empty() {
      let events = self.next().await;
      assert!(events.iter().all(|(p, _)| p != &self.dir), "{events:?}");
      pending.retain(|event| !events.contains(event));
    }
  }

  async fn assert_silent(&mut self) {
    self.send_marker();
    assert_eq!(self.next().await, [(self.marker.clone(), Create)]);
  }
}

#[tokio::test]
async fn ignored_native_events_do_not_suppress_injected_changes() {
  let mut f = watch_missing_directory().await;
  f.notify(&f.dir, CREATE_DIR);
  f.notify(&f.dir, METADATA);
  f.assert_silent().await;
  f.analyzer.on_scanned_change(&f.dir);
  assert_eq!(f.next().await, [(f.dir, Change)]);
}

#[tokio::test]
async fn missing_tracks_directory_existence_only() {
  let mut f = watch_missing_directory().await;
  let (files, _) = f.analyzer.collect_time_info_entries();
  assert!(files.contains(&(f.dir.to_string(), TimeInfoEntry::ExistenceOnlyTimeEntry)));

  let updated = old_mtime() + Duration::from_secs(60);
  set_modified(&f.dir, updated);
  f.notify(&f.dir, METADATA);
  f.assert_silent().await;

  fs::remove_dir(&f.dir).expect("remove directory");
  f.notify(&f.dir, REMOVE_DIR);
  assert_eq!(f.next().await, [(f.dir.clone(), Remove)]);

  fs::create_dir(&f.dir).expect("recreate directory");
  set_modified(&f.dir, updated);
  f.notify(&f.dir, CREATE_DIR);
  assert_eq!(f.next().await, [(f.dir, Create)]);
}

#[tokio::test]
async fn missing_reports_identical_injected_changes_once() {
  let mut f = watch_missing_directory().await;
  f.analyzer.on_scanned_change(&f.dir);
  f.analyzer.on_scanned_change(&f.dir);
  assert_eq!(f.next().await, [(f.dir.clone(), Change)]);
  f.assert_silent().await;
}

#[cfg(unix)]
#[tokio::test]
async fn missing_ignores_atomic_directory_replacement() {
  use notify::{Event, event::RenameMode};

  for mode in [RenameMode::To, RenameMode::Both, RenameMode::Any] {
    let mut f = watch_missing_directory().await;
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
    f.assert_silent().await;
  }
}

#[tokio::test]
async fn directory_metadata_changes_notify_only_the_parent_context() {
  let mut f = watch_missing_directory().await;
  f.watch_parent().await;
  set_modified(&f.dir, old_mtime() + Duration::from_secs(60));
  f.notify(&f.dir, METADATA);
  assert_eq!(f.next().await, [(f.parent, Change)]);
}

#[tokio::test]
async fn missing_stays_silent_while_the_directory_remains_present() {
  let mut f = watch_missing_directory().await;
  f.replace_directory();
  f.assert_silent().await;
}

#[tokio::test]
async fn directory_replacement_notifies_only_the_parent_context() {
  let mut f = watch_missing_directory().await;
  f.watch_parent().await;
  f.replace_directory();
  assert_eq!(f.next().await, [(f.parent.clone(), Change)]);
  f.assert_no_missing_until_marker(vec![]).await;
}

#[tokio::test]
async fn file_subscriptions_survive_directory_replacement() {
  let mut f = watch_missing_directory().await;
  let file = InternedPath::from(f.dir.join("leaf.js"));
  fs::write(&file, "old").expect("write leaf");
  set_modified(&file, old_mtime());
  set_modified(&f.dir, old_mtime());
  f.watch(&[&file], &[], &[]).await;
  f.replace_directory();
  f.assert_no_missing_until_marker(vec![(file.clone(), Remove)])
    .await;

  fs::write(&file, "new").expect("create leaf");
  set_modified(&file, old_mtime());
  f.notify(&file, EventKind::Create(CreateKind::File));
  assert_eq!(f.next().await, [(file, Create)]);
}

#[tokio::test]
async fn file_and_missing_subscriptions_survive_directory_recreation() {
  let mut f = watch_missing_directory().await;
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

  fs::write(&file, "new").expect("create leaf");
  f.notify(&file, EventKind::Create(CreateKind::File));
  let changed = f.next().await;
  assert!(changed.iter().any(|(p, _)| p == &file), "{changed:?}");
  assert!(changed.iter().all(|(p, _)| p != &f.dir), "{changed:?}");
}
