#![cfg(unix)]

use std::{
  fs,
  io::Write,
  os::unix::fs::symlink,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions, TimeInfoEntry,
};
use tokio::sync::mpsc;

type Batch = Result<FxHashSet<String>, String>;

#[derive(Clone)]
struct Recorder {
  batches: mpsc::UnboundedSender<Batch>,
  raw: mpsc::UnboundedSender<String>,
}

impl EventHandler for Recorder {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self.raw.send(path).expect("send raw event");
    Ok(())
  }
}

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.batches.send(Ok(changed)).expect("send changes");
  }

  fn on_error(&self, error: rspack_error::Error) {
    self
      .batches
      .send(Err(error.to_string()))
      .expect("send error");
  }
}

struct Subscription {
  watcher: FsWatcher,
  recorder: Recorder,
  batches: mpsc::UnboundedReceiver<Batch>,
  raw: mpsc::UnboundedReceiver<String>,
}

impl Subscription {
  fn new() -> Self {
    let (tx, batches) = mpsc::unbounded_channel();
    let (events, raw) = mpsc::unbounded_channel();
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      Default::default(),
    );
    Self {
      watcher,
      recorder: Recorder {
        batches: tx,
        raw: events,
      },
      raw,
      batches,
    }
  }

  async fn watch(&self, file: Option<&Path>, ctx: Option<&Path>, missing: Option<&Path>) {
    let delta =
      |path: Option<&Path>| (path.map(InternedPath::from).into_iter(), std::iter::empty());
    self
      .watcher
      .watch(
        delta(file),
        delta(ctx),
        delta(missing),
        SystemTime::now() + Duration::from_secs(60),
        Box::new(self.recorder.clone()),
        Box::new(self.recorder.clone()),
      )
      .await;
  }

  async fn batch(&mut self) -> Batch {
    tokio::time::timeout(Duration::from_secs(5), self.batches.recv())
      .await
      .expect("watch notification")
      .expect("watcher closed")
  }

  fn safe_time(&self, ctx: &Path) -> u64 {
    self
      .watcher
      .collect_time_info_entries()
      .1
      .into_iter()
      .find_map(|(name, entry)| {
        if name == ctx.as_str()
          && let TimeInfoEntry::OnlySafeTimeEntry { safe_time } = entry
        {
          return Some(safe_time);
        }
        None
      })
      .expect("context safe time")
  }
}

fn create_link(tmp: &tempfile::TempDir) -> (PathBuf, PathBuf, PathBuf) {
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonical project path")
    .assert_utf8();
  let ctx = root.join("ctx");
  let external = root.join("external");
  let target = external.join("real.js");
  let link = ctx.join("link.js");
  fs::create_dir(&ctx).expect("create context");
  fs::create_dir(&external).expect("create external directory");
  fs::write(&target, "initial").expect("write target");
  symlink(&target, &link).expect("create file symlink");
  (ctx, link, target)
}

async fn check_explicit_link(missing: bool) {
  let tmp = tempfile::tempdir().expect("temporary project");
  let (ctx, link, target) = create_link(&tmp);
  // The unchanged link timestamp must be older than the 2 s filesystem accuracy window.
  tokio::time::sleep(Duration::from_millis(2100)).await;

  let mut sub = Subscription::new();
  if missing {
    sub.watch(None, Some(&ctx), Some(&link)).await;
  } else {
    sub.watch(Some(&link), Some(&ctx), None).await;
  }
  let before = sub.safe_time(&ctx);
  fs::OpenOptions::new()
    .append(true)
    .open(&target)
    .expect("open target")
    .write_all(b" edit")
    .expect("edit target");
  let changed = sub.batch().await.expect("watch linked file");
  assert!(changed.contains(link.as_str()), "{changed:?}");
  assert!(changed.contains(ctx.as_str()), "{changed:?}");
  assert!(sub.safe_time(&ctx) > before);
  assert_eq!(
    sub.raw.try_recv().expect("raw link notification"),
    link.as_str()
  );
  // One append generates one inotify data event, regardless of the subscription count.
  #[cfg(target_os = "linux")]
  assert!(sub.raw.try_recv().is_err(), "duplicate link notification");
  sub.watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn explicit_file_link_still_notifies_its_context() {
  check_explicit_link(false).await;
}

#[tokio::test]
async fn explicit_missing_link_still_notifies_its_context() {
  check_explicit_link(true).await;
}

#[tokio::test]
async fn context_file_symlink_reports_target_edit_made_during_compile_window() {
  for pre_scanned_target_dir in [false, true] {
    for edited_in_window in [true, false] {
      let tmp = tempfile::tempdir().expect("temporary project");
      let (ctx, link, target) = create_link(&tmp);
      let data_dir = target.parent().expect("data dir");
      let sibling = data_dir.join("sibling.js");
      fs::write(&sibling, "sibling").expect("write sibling");

      let old = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
      for p in [&target, &sibling, ctx.as_path(), data_dir] {
        fs::File::open(p)
          .expect("open aged path")
          .set_modified(old)
          .expect("age path");
      }
      let status = std::process::Command::new("touch")
        .args(["-h", "-t", "202001010000", link.as_str()])
        .status()
        .expect("age link");
      assert!(status.success());

      let mut sub = Subscription::new();
      if pre_scanned_target_dir {
        sub.watch(Some(&sibling), None, None).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        while sub.batches.try_recv().is_ok() {}
      }

      let start_time = SystemTime::now();
      tokio::time::sleep(Duration::from_millis(60)).await;
      if edited_in_window {
        fs::write(&target, "edited-during-compile").expect("edit target");
      }
      tokio::time::sleep(Duration::from_millis(200)).await;

      sub
        .watcher
        .watch(
          (std::iter::empty(), std::iter::empty()),
          (
            std::iter::once(InternedPath::from(&ctx)),
            std::iter::empty(),
          ),
          (std::iter::empty(), std::iter::empty()),
          start_time,
          Box::new(sub.recorder.clone()),
          Box::new(sub.recorder.clone()),
        )
        .await;

      if edited_in_window {
        let changed = sub
          .batch()
          .await
          .expect("compile-window target edit must invalidate ctx");
        assert!(
          changed.contains(ctx.as_str()),
          "expected ctx invalidated (pre_scanned={pre_scanned_target_dir}): {changed:?}"
        );
      } else {
        let quiet = tokio::time::timeout(Duration::from_millis(300), sub.batches.recv()).await;
        assert!(
          quiet.is_err(),
          "aged target untouched in window must stay quiet (pre_scanned={pre_scanned_target_dir}): {quiet:?}"
        );
      }
      sub.watcher.close().await.expect("close watcher");
    }
  }
}

#[cfg(target_os = "linux")]
mod linux {
  use std::os::unix::fs::PermissionsExt;

  use super::*;

  fn set_parent_mode(target: &Path, mode: u32) {
    let parent = target.parent().expect("target parent");
    fs::set_permissions(parent, fs::Permissions::from_mode(mode)).expect("set parent permissions");
  }

  #[tokio::test]
  async fn inaccessible_link_parent_does_not_interrupt_the_context_and_is_retried() {
    let tmp = tempfile::tempdir().expect("temporary project");
    let (ctx, link, target) = create_link(&tmp);
    let source = ctx.join("index.js");
    fs::write(&source, "initial").expect("write source");
    set_parent_mode(&target, 0o111);
    assert_eq!(
      fs::read_to_string(&link).expect("read through link"),
      "initial"
    );

    let mut sub = Subscription::new();
    for ctx_delta in [Some(ctx.as_path()), None] {
      sub.watch(None, ctx_delta, None).await;
      fs::write(&source, "edit").expect("edit source");
      assert!(
        sub
          .batch()
          .await
          .expect("watch context")
          .contains(ctx.as_str())
      );
      sub.watcher.pause().expect("pause");
    }

    set_parent_mode(&target, 0o700);
    sub.watch(None, None, None).await;
    fs::write(&target, "updated").expect("edit target");
    assert!(
      sub
        .batch()
        .await
        .expect("retry external watch")
        .contains(ctx.as_str())
    );
    sub.watcher.close().await.expect("close watcher");
  }

  #[tokio::test]
  async fn explicit_subscription_to_a_link_target_still_reports_watch_errors() {
    let tmp = tempfile::tempdir().expect("temporary project");
    let (ctx, _, target) = create_link(&tmp);
    set_parent_mode(&target, 0o111);
    let external = target.parent().expect("target parent");
    let can_read = fs::read_dir(external).is_ok();
    let mut sub = Subscription::new();
    sub.watch(None, Some(&ctx), None).await;
    sub.watch(Some(&target), None, None).await;
    set_parent_mode(&target, 0o700);
    if !can_read {
      let error = sub.batch().await.expect_err("explicit watch must fail");
      assert!(error.contains(external.as_str()), "{error}");
    }
    sub.watcher.close().await.expect("close watcher");
  }
}
