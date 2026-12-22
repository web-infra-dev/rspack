#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Recorder(mpsc::UnboundedSender<Batch>);

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self.0.send((changed, deleted)).expect("record batch");
  }
}

impl EventHandler for Recorder {}

struct Fixture {
  _tmp: tempfile::TempDir,
  entry: PathBuf,
  v1: PathBuf,
  v2: PathBuf,
}

impl Fixture {
  fn new() -> Self {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    for dir in ["src", "pkg-v1", "pkg-v2"] {
      fs::create_dir(root.join(dir)).expect("mkdir");
    }
    let entry = root.join("src/entry.js");
    let v1 = root.join("pkg-v1/index.js");
    fs::write(&v1, "one").expect("v1");
    symlink(&v1, &entry).expect("entry");
    Self {
      _tmp: tmp,
      entry,
      v1,
      v2: root.join("pkg-v2/index.js"),
    }
  }

  fn retarget(&self, target: &Path) {
    let staged = self.entry.with_file_name(".next");
    symlink(target, &staged).expect("stage link");
    fs::rename(staged, &self.entry).expect("replace link");
  }
}

struct Watch {
  watcher: FsWatcher,
  tx: mpsc::UnboundedSender<Batch>,
  rx: mpsc::UnboundedReceiver<Batch>,
}

impl Watch {
  async fn start(files: &[&Path], ignored: FsWatcherIgnored) -> Self {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        ..Default::default()
      },
      ignored,
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let watch = Self { watcher, tx, rx };
    watch.update(files, &[]).await;
    watch
  }

  async fn update(&self, added: &[&Path], removed: &[&Path]) {
    self.update_at(added, removed, UNIX_EPOCH).await;
  }

  async fn refresh(&self) {
    self.update_at(&[], &[], std::time::SystemTime::now()).await;
  }

  async fn update_at(&self, added: &[&Path], removed: &[&Path], start: std::time::SystemTime) {
    self
      .watcher
      .watch(
        (
          added.iter().copied().map(InternedPath::from),
          removed.iter().copied().map(InternedPath::from),
        ),
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        start,
        Box::new(Recorder(self.tx.clone())),
        Box::new(Recorder(self.tx.clone())),
      )
      .await;
  }

  async fn expect(&mut self, step: &str, changed: &[&Path], deleted: &[&Path]) {
    let paths = |paths: &[&Path]| paths.iter().map(|p| p.to_string()).collect();
    let batch = timeout(Duration::from_secs(5), self.rx.recv())
      .await
      .expect(step);
    assert_eq!(batch, Some((paths(changed), paths(deleted))), "{step}");
  }

  async fn expect_quiet(&mut self, step: &str) {
    let batch = timeout(Duration::from_millis(300), self.rx.recv()).await;
    assert!(batch.is_err(), "{step}: {batch:?}");
  }

  async fn finish(self, remaining: &[&Path]) {
    self.update(&[], remaining).await;
    assert_eq!(self.watcher.index_sizes(), (0, 0));
    self.watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn retarget_follows_creation_and_edits_in_an_unwatched_directory() {
  let f = Fixture::new();
  let files = [f.entry.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &files, &[]).await;
  watch.refresh().await;
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect("create v2", &files, &[]).await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("edit v2", &files, &[]).await;
  fs::remove_file(&f.v2).expect("delete v2");
  watch.expect("delete v2", &[], &files).await;
  watch.finish(&files).await;
}

#[tokio::test]
async fn retarget_through_a_missing_directory_does_not_follow_the_normalized_path() {
  let f = Fixture::new();
  let files = [f.entry.as_path(), f.v2.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &[&f.entry], &[&f.v2]).await;

  f.retarget(Path::new("../pkg-v2/missing/../index.js"));
  watch.expect("retarget", &[&f.entry], &[]).await;
  watch.refresh().await;

  fs::write(&f.v2, "two").expect("create v2");
  assert!(!f.entry.try_exists().expect("check dangling link"));
  watch.expect("create v2", &[&f.v2], &[]).await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("edit v2", &[&f.v2], &[]).await;
  watch.finish(&files).await;
}

#[tokio::test]
async fn directory_only_link_does_not_follow_a_new_regular_file() {
  for destination in ["../pkg-v2/index.js/", "../pkg-v2/index.js/."] {
    let f = Fixture::new();
    let files = [f.entry.as_path(), f.v2.as_path()];
    let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
    watch.expect("initial scan", &[&f.entry], &[&f.v2]).await;
    f.retarget(Path::new(destination));
    watch.expect("retarget", &[&f.entry], &[]).await;
    watch.refresh().await;

    fs::write(&f.v2, "two").expect("create v2");
    assert_eq!(
      fs::metadata(&f.entry)
        .expect_err("link requires a directory")
        .kind(),
      std::io::ErrorKind::NotADirectory
    );
    watch.expect("create v2", &[&f.v2], &[]).await;
    fs::write(&f.v2, "edited").expect("edit v2");
    watch.expect("edit v2", &[&f.v2], &[]).await;
    watch.finish(&files).await;
  }
}

#[tokio::test]
async fn multi_hop_directory_only_file_link_does_not_follow_regular_file() {
  for suffix in ["/", "/."] {
    let f = Fixture::new();
    let intermediate = f.entry.with_file_name("intermediate");
    let raw_target = format!("{}{suffix}", f.v2);
    symlink(&raw_target, &intermediate).expect("intermediate -> v2 with trailing dir component");

    let files = [f.entry.as_path(), f.v2.as_path()];
    let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
    watch.expect("initial scan", &[&f.entry], &[&f.v2]).await;

    f.retarget(&intermediate);
    watch
      .expect("retarget to multi-hop", &[&f.entry], &[])
      .await;
    watch.refresh().await;

    fs::write(&f.v2, "two").expect("create regular file at v2");
    assert_eq!(
      fs::metadata(&f.entry)
        .expect_err("multi-hop link requires a directory")
        .kind(),
      std::io::ErrorKind::NotADirectory
    );
    watch.expect("create v2", &[&f.v2], &[]).await;
    fs::write(&f.v2, "edited").expect("edit v2");
    watch.expect("edit v2", &[&f.v2], &[]).await;
    watch.finish(&files).await;
  }
}

#[tokio::test]
async fn file_through_trailing_slash_directory_symlink_hop_still_follows_regular_file() {
  let f = Fixture::new();
  let pkg_v2 = f.v2.parent().expect("pkg-v2 dir");
  let dir_link = f.entry.with_file_name("dir-link");
  symlink(format!("{pkg_v2}/"), &dir_link).expect("dir-link -> pkg-v2/");

  // Case 1: entry.js -> dir-link/index.js (intermediate directory hop has trailing slash).
  let files = [f.entry.as_path(), f.v2.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &[&f.entry], &[&f.v2]).await;

  f.retarget(&dir_link.join("index.js"));
  watch
    .expect("retarget via dir-link", &[&f.entry], &[])
    .await;
  watch.refresh().await;

  fs::write(&f.v2, "two").expect("create v2");
  watch.expect("create v2", &[&f.entry, &f.v2], &[]).await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("edit v2", &[&f.entry, &f.v2], &[]).await;
  watch.finish(&files).await;
}

#[tokio::test]
async fn directory_only_link_detaches_the_old_file_and_can_be_retargeted_again() {
  let f = Fixture::new();
  fs::write(&f.v2, "two").expect("create v2");
  let files = [f.entry.as_path(), f.v1.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(Path::new("../pkg-v2/index.js/"));
  watch.expect("retarget", &[&f.entry], &[]).await;
  watch.refresh().await;
  fs::write(&f.v1, "old").expect("edit v1");
  watch.expect("edit v1", &[&f.v1], &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget to file", &[&f.entry], &[]).await;
  watch.refresh().await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("edit v2", &[&f.entry], &[]).await;
  watch.finish(&files).await;
}

#[tokio::test]
async fn retarget_stops_v1_notifications_and_can_be_unsubscribed_before_creation() {
  let f = Fixture::new();
  let files = [f.entry.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &files, &[]).await;
  watch.refresh().await;
  fs::write(&f.v1, "old").expect("edit v1");
  watch.expect_quiet("edit v1").await;
  watch.update(&[], &files).await;
  assert_eq!(watch.watcher.index_sizes(), (0, 0));
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect_quiet("creation after unsubscribe").await;
  watch.watcher.close().await.expect("close");
}

#[tokio::test]
async fn retarget_preserves_shared_alias_and_direct_subscriptions() {
  let f = Fixture::new();
  let alias = f.entry.with_file_name("alias.js");
  symlink(&f.v1, &alias).expect("alias");
  let mut watch = Watch::start(&[&f.entry, &alias, &f.v1, &f.v2], FsWatcherIgnored::None).await;
  watch
    .expect("initial scan", &[&f.entry, &alias, &f.v1], &[&f.v2])
    .await;
  f.retarget(&f.v2);
  watch.expect("retarget", &[&f.entry], &[]).await;
  watch.refresh().await;
  fs::write(&f.v1, "old").expect("edit v1");
  watch.expect("edit v1", &[&alias, &f.v1], &[]).await;
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect("create v2", &[&f.entry, &f.v2], &[]).await;
  watch.update(&[], &[&f.entry]).await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("after unsubscribe", &[&f.v2], &[]).await;
  watch.finish(&[&alias, &f.v1, &f.v2]).await;
}

#[tokio::test]
async fn ignored_dangling_target_detaches_the_old_file_but_keeps_the_link() {
  let f = Fixture::new();
  let files = [f.entry.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::Path(f.v2.to_string())).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &files, &[]).await;
  watch.refresh().await;
  fs::write(&f.v1, "old").expect("edit v1");
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect_quiet("old and ignored targets").await;
  f.retarget(&f.v1);
  watch.expect("retarget back", &files, &[]).await;
  watch.refresh().await;
  fs::write(&f.v1, "edited").expect("edit v1");
  watch.expect("edit v1 again", &files, &[]).await;
  watch.finish(&files).await;
}

#[tokio::test]
async fn retarget_to_absent_file_does_not_change_its_parent() {
  let f = Fixture::new();
  let parent = f.v2.parent().expect("target parent");
  let mut watch = Watch::start(&[&f.entry], FsWatcherIgnored::None).await;
  watch.expect("initial scan", &[&f.entry], &[]).await;
  watch
    .watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (
        std::iter::once(InternedPath::from(parent)),
        std::iter::empty(),
      ),
      UNIX_EPOCH,
      Box::new(Recorder(watch.tx.clone())),
      Box::new(Recorder(watch.tx.clone())),
    )
    .await;
  watch.expect("watch parent", &[parent], &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &[&f.entry], &[]).await;
  watch.refresh().await;
  fs::write(&f.v2, "two").expect("create target");
  watch.expect("create target", &[&f.entry], &[]).await;
  watch.watcher.close().await.expect("close");
}

#[tokio::test]
async fn retarget_to_absent_file_does_not_change_watched_parent_directory() {
  let f = Fixture::new();
  let parent = f.v2.parent().expect("target parent");
  let mut watch = Watch::start(&[&f.entry], FsWatcherIgnored::None).await;
  watch.expect("initial scan", &[&f.entry], &[]).await;
  watch
    .watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (
        std::iter::once(InternedPath::from(parent)),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      UNIX_EPOCH,
      Box::new(Recorder(watch.tx.clone())),
      Box::new(Recorder(watch.tx.clone())),
    )
    .await;
  watch.expect("watch parent", &[parent], &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &[&f.entry], &[]).await;
  watch.refresh().await;
  fs::write(&f.v2, "two").expect("create target");
  watch
    .expect("create target", &[&f.entry, parent], &[])
    .await;
  watch.watcher.close().await.expect("close");
}

#[tokio::test]
async fn initial_watch_of_dangling_symlink_does_not_invalidate_target_parent_dir() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let src = root.join("src");
  let pkg = root.join("pkg");
  fs::create_dir(&src).expect("mkdir src");
  fs::create_dir(&pkg).expect("mkdir pkg");
  let target = pkg.join("a.js");
  let link = src.join("link.js");
  symlink(&target, &link).expect("create dangling link");

  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  fs::File::open(&pkg)
    .expect("open pkg")
    .set_modified(old)
    .expect("age pkg");
  let status = std::process::Command::new("touch")
    .args(["-h", "-t", "202001010000", link.as_str()])
    .status()
    .expect("age symlink");
  assert!(status.success());
  #[cfg(target_os = "macos")]
  tokio::time::sleep(Duration::from_millis(500)).await;

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let (tx, rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (
        std::iter::once(InternedPath::from(&link)),
        std::iter::empty(),
      ),
      (
        std::iter::once(InternedPath::from(&pkg)),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
    .await;

  let mut watch = Watch { watcher, tx, rx };
  watch
    .expect(
      "initial dangling scan reports only link removal",
      &[],
      &[&link],
    )
    .await;
  watch.expect_quiet("no extra initial batch").await;

  fs::write(&target, "created").expect("create target");
  watch
    .expect(
      "creating target notifies both link and pkg",
      &[&link, &pkg],
      &[],
    )
    .await;

  fs::write(&target, "edited").expect("edit target");
  watch
    .expect(
      "editing target notifies both link and pkg",
      &[&link, &pkg],
      &[],
    )
    .await;
  watch.watcher.close().await.expect("close");
}

#[tokio::test]
async fn dangling_directory_symlink_with_trailing_slash_or_dot_recovers_on_target_creation() {
  for suffix in ["/", "/."] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let app = root.join("app");
    let external = root.join("external");
    fs::create_dir(&app).expect("mkdir app");
    fs::create_dir(&external).expect("mkdir external");

    let target = external.join("pkg");
    let alias = app.join("alias");
    let raw_dest = format!("{target}{suffix}");
    symlink(&raw_dest, &alias).expect("create dangling dir symlink");
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    watcher
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (
          std::iter::once(InternedPath::from(&alias)),
          std::iter::empty(),
        ),
        (std::iter::empty(), std::iter::empty()),
        std::time::SystemTime::now() + Duration::from_secs(60),
        Box::new(Recorder(tx.clone())),
        Box::new(Recorder(tx.clone())),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    let mut watch = Watch { watcher, tx, rx };
    fs::create_dir(&target).expect("create external target dir");
    watch
      .expect(
        &format!("creating target dir recovers dangling alias ({suffix})"),
        &[&alias],
        &[],
      )
      .await;

    let entry = target.join("entry.js");
    fs::write(&entry, "v1").expect("create file in recovered target");
    watch
      .expect(
        &format!("creating child file notifies alias ({suffix})"),
        &[&alias],
        &[],
      )
      .await;

    fs::write(&entry, "v2").expect("edit file in recovered target");
    watch
      .expect(
        &format!("editing child file notifies alias ({suffix})"),
        &[&alias],
        &[],
      )
      .await;

    watch.watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn intermediate_regular_file_under_symlink_recovers_when_replaced_by_directory() {
  for (as_missing, nested_sub) in [(true, false), (false, false), (true, true)] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let app = root.join("app");
    let ext_pkg = root.join("external/pkg");
    fs::create_dir(&app).expect("mkdir app");
    fs::create_dir_all(&ext_pkg).expect("mkdir external/pkg");

    let dist = ext_pkg.join("dist");
    fs::write(&dist, "blocking regular file").expect("write blocking file");

    let pkg_link = app.join("pkg");
    symlink(&ext_pkg, &pkg_link).expect("symlink app/pkg -> external/pkg");
    let watched_logical = if nested_sub {
      pkg_link.join("dist/sub/index.js")
    } else {
      pkg_link.join("dist/index.js")
    };
    let target_file = if nested_sub {
      dist.join("sub/index.js")
    } else {
      dist.join("index.js")
    };
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (files, missing) = if as_missing {
      (vec![], vec![InternedPath::from(&watched_logical)])
    } else {
      (vec![InternedPath::from(&watched_logical)], vec![])
    };
    watcher
      .watch(
        (files.into_iter(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        (missing.into_iter(), std::iter::empty()),
        std::time::SystemTime::now() + Duration::from_secs(60),
        Box::new(Recorder(tx.clone())),
        Box::new(Recorder(tx.clone())),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    let mut watch = Watch { watcher, tx, rx };

    // Editing the blocking regular file must stay silent.
    fs::write(&dist, "still a regular file").expect("edit blocking file");
    watch
      .expect_quiet("editing blocking regular file stays silent")
      .await;

    // Replace the blocking regular file with a directory and create the target file.
    fs::remove_file(&dist).expect("remove blocking file");
    if nested_sub {
      fs::create_dir_all(dist.join("sub")).expect("mkdir dist/sub");
    } else {
      fs::create_dir(&dist).expect("mkdir dist");
    }
    fs::write(&target_file, "v1").expect("create target file");
    watch
      .expect(
        &format!("replacing regular file with dir recovers watch (missing={as_missing}, nested={nested_sub})"),
        &[&watched_logical],
        &[],
      )
      .await;

    fs::write(&target_file, "v2").expect("edit target file");
    watch
      .expect(
        "subsequent edit notifies recovered watch",
        &[&watched_logical],
        &[],
      )
      .await;

    watch.watcher.close().await.expect("close");
  }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn retry_on_watch_preserves_initial_removal_only_for_direct_subscriber() {
  let f = Fixture::new();
  let mut watch = Watch::start(&[&f.entry], FsWatcherIgnored::None).await;
  watch.expect("initial scan", &[&f.entry], &[]).await;
  retarget_without_read_access(&f, &mut watch).await;
  watch.update(&[&f.v2], &[]).await;
  watch.expect("watch target", &[], &[&f.v2]).await;
  fs::write(&f.v2, "two").expect("create target");
  watch.expect("create target", &[&f.entry, &f.v2], &[]).await;
  watch.finish(&[&f.entry, &f.v2]).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn retry_on_another_retarget_preserves_both_links_to_the_same_absent_file() {
  let f = Fixture::new();
  let alias = f.entry.with_file_name("alias.js");
  symlink(&f.v1, &alias).expect("alias");
  let files = [f.entry.as_path(), alias.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &files, &[]).await;
  retarget_without_read_access(&f, &mut watch).await;
  let staged = alias.with_file_name(".next");
  symlink(&f.v2, &staged).expect("stage alias");
  fs::rename(staged, &alias).expect("retarget alias");
  watch.expect("retarget alias", &[&alias], &[]).await;
  watch.refresh().await;
  fs::write(&f.v2, "two").expect("create target");
  watch.expect("create target", &files, &[]).await;
  watch.finish(&files).await;
}

#[cfg(target_os = "linux")]
async fn retarget_without_read_access(f: &Fixture, watch: &mut Watch) {
  use std::os::unix::fs::PermissionsExt;

  let parent = f.v2.parent().expect("target parent");

  // Allow lookup through the link but deny inotify_add_watch until the next watch().
  fs::set_permissions(parent, fs::Permissions::from_mode(0o111)).expect("deny read");
  let can_read = fs::read_dir(parent).is_ok();
  f.retarget(&f.v2);
  watch.expect("retarget", &[&f.entry], &[]).await;
  watch.refresh().await;
  fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).expect("restore access");
  if !can_read {
    assert!(rspack_watcher::testing::directory_watcher_has_no_files(
      &watch.watcher,
      &InternedPath::from(parent)
    ));
  }
}
