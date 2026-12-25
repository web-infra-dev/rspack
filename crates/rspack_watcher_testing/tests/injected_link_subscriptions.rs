#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

impl EventHandler for Events {
  fn on_context_remove(&self, path: String) -> rspack_error::Result<()> {
    self.0.lock().expect("event log").push(path);
    Ok(())
  }
}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}
}

enum Scenario {
  IgnoredAlias,
  ContextOnly,
  MissingFile,
  PresentFile,
  IgnoredTarget,
}

async fn flush(watcher: &FsWatcher, marker: &Utf8Path) {
  watcher.trigger_event(&InternedPath::from(marker), FsEventKind::Change);
  tokio::time::timeout(Duration::from_secs(4), async {
    while !watcher.peek_aggregated().1.contains(marker.as_str()) {
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  })
  .await
  .expect("injected marker processed");
}

async fn inject(scenario: Scenario) {
  let ignored_alias = matches!(scenario, Scenario::IgnoredAlias);
  let watch_context = !ignored_alias;
  let watch_file = !matches!(scenario, Scenario::ContextOnly);
  let present = matches!(scenario, Scenario::PresentFile);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let app = root.join("app");
  let shared = root.join("shared");
  let link = app.join("link");
  fs::create_dir(&app).expect("create app");
  fs::create_dir(&shared).expect("create shared");
  symlink(&shared, &link).expect("link shared");
  let logical = link.join("virtual.js");
  let physical = shared.join("virtual.js");
  if present {
    fs::write(&physical, "ready").expect("create file");
    // Keep the timestamp within the freshness window during event injection.
    fs::File::options()
      .write(true)
      .open(&physical)
      .expect("open file")
      .set_modified(SystemTime::now() + Duration::from_secs(60))
      .expect("set modified time");
  }
  let barrier = root.join("barrier");
  let ready = root.join("ready");
  let ignored = if ignored_alias {
    FsWatcherIgnored::Path(link.to_string())
  } else if matches!(scenario, Scenario::IgnoredTarget) {
    FsWatcherIgnored::Path(shared.to_string())
  } else {
    FsWatcherIgnored::None
  };
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(30_000),
      ..Default::default()
    },
    ignored,
  );
  let events = Events::default();
  let intern = |p: &Utf8Path| InternedPath::from(p);
  let mut files = Vec::new();
  if watch_file {
    files.push(intern(&physical));
  }
  let dirs = watch_context.then(|| intern(&app));
  let empty = std::iter::empty;
  watcher
    .watch(
      (files.into_iter(), empty()),
      (dirs.into_iter(), empty()),
      ([intern(&ready), intern(&barrier)].into_iter(), empty()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  // Missing subscriptions suppress the initial removal. Inject one to drain
  // the scan queue before checking the effect of the event under test.
  flush(&watcher, &ready).await;
  watcher.take_aggregated();
  events.0.lock().expect("context removals").clear();
  watcher.trigger_event(&intern(&logical), FsEventKind::Change);
  flush(&watcher, &barrier).await;
  let (changed, removed) = watcher.peek_aggregated();
  watcher.close().await.expect("close watcher");
  assert_eq!(
    changed.contains(app.as_str()),
    watch_context,
    "changed {changed:?}, removed {removed:?}"
  );
  assert_eq!(
    changed.contains(physical.as_str()) || removed.contains(physical.as_str()),
    watch_file && !ignored_alias && !matches!(scenario, Scenario::IgnoredTarget),
    "changed {changed:?}, removed {removed:?}"
  );
  if watch_context && !present {
    assert_eq!(
      *events.0.lock().expect("context removals"),
      [logical.to_string()]
    );
  }
}

#[tokio::test]
async fn ignored_alias_cannot_invalidate_a_watched_physical_file() {
  inject(Scenario::IgnoredAlias).await;
}

#[tokio::test]
async fn absent_linked_child_invalidates_its_logical_context() {
  inject(Scenario::ContextOnly).await;
}

#[tokio::test]
async fn injected_removal_reaches_both_context_and_file() {
  inject(Scenario::MissingFile).await;
}

#[tokio::test]
async fn present_linked_child_reaches_both_context_and_file() {
  inject(Scenario::PresentFile).await;
}

#[tokio::test]
async fn ignored_target_does_not_hide_the_logical_context() {
  inject(Scenario::IgnoredTarget).await;
}

#[tokio::test]
async fn injected_virtual_file_under_symlink_dir_respects_logical_scope_and_ignored() {
  for (nested_parent, watch_ctx, ignore_physical) in [
    (false, false, false),
    (false, true, false),
    (false, false, true),
    (true, false, false),
  ] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let ctx = root.join("ctx");
    fs::create_dir(&ctx).expect("create ctx");
    let app = root.join("app");
    let alias = if nested_parent {
      fs::create_dir(&app).expect("create app");
      app.join("alias")
    } else {
      root.join("alias")
    };
    symlink(&ctx, &alias).expect("symlink alias -> ctx");
    // Age out initial setup writes so macOS FSEvents cannot deliver late setup events.
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let virtual_file = alias.join("virtual.js");
    let nested_virtual = alias.join("nested/virtual.js");
    let physical_virtual = ctx.join("virtual.js");
    let ready = root.join("ready");
    let barrier = root.join("barrier");
    let ignored = if ignore_physical {
      FsWatcherIgnored::Path(physical_virtual.to_string())
    } else {
      FsWatcherIgnored::None
    };
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(30_000),
        ..Default::default()
      },
      ignored,
    );
    let events = Events::default();
    let intern = |p: &Utf8Path| InternedPath::from(p);
    let mut dirs = vec![intern(&alias)];
    if watch_ctx {
      dirs.push(intern(&ctx));
    }
    if nested_parent {
      dirs.push(intern(&app));
    }
    let files = if nested_parent {
      vec![intern(&physical_virtual)]
    } else {
      vec![]
    };
    watcher
      .watch(
        (files.into_iter(), std::iter::empty()),
        (dirs.into_iter(), std::iter::empty()),
        (
          [intern(&ready), intern(&barrier)].into_iter(),
          std::iter::empty(),
        ),
        SystemTime::now() + Duration::from_secs(2),
        Box::new(events.clone()),
        Box::new(events.clone()),
      )
      .await;

    flush(&watcher, &ready).await;
    for target in [&virtual_file, &nested_virtual] {
      if nested_parent && target == &nested_virtual {
        continue;
      }
      watcher.take_aggregated();
      events.0.lock().expect("context removals").clear();
      watcher.trigger_event(&intern(target), FsEventKind::Change);
      flush(&watcher, &barrier).await;
      let (changed, removed) = watcher.peek_aggregated();
      assert!(
        changed.contains(alias.as_str()),
        "alias must invalidate (nested={nested_parent}, ctx={watch_ctx}, ign={ignore_physical}): {changed:?}"
      );
      if watch_ctx {
        assert!(
          !changed.contains(ctx.as_str()),
          "ctx must stay quiet: {changed:?}"
        );
      }
      if nested_parent {
        assert!(
          !changed.contains(app.as_str()),
          "ancestor app must stay quiet: {changed:?}"
        );
        assert!(
          removed.contains(physical_virtual.as_str()),
          "physical file sub must fire: {removed:?}"
        );
      }
      assert_eq!(
        *events.0.lock().expect("context removals"),
        [target.to_string()]
      );
    }
    watcher.close().await.expect("close watcher");
  }
}

#[tokio::test]
async fn injected_virtual_file_under_symlink_dir_does_not_taint_shared_physical_dir_attach_time() {
  for ignore_physical in [false, true] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let ctx = root.join("ctx");
    let alias = root.join("alias");
    fs::create_dir(&ctx).expect("create ctx");
    symlink(&ctx, &alias).expect("symlink alias -> ctx");
    fs::File::open(&ctx)
      .expect("open ctx")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
      .expect("age ctx");
    // Age out initial setup writes so macOS FSEvents cannot deliver late setup events.
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let logical_virtual = alias.join("virtual.js");
    let physical_virtual = ctx.join("virtual.js");
    let ready = root.join("ready");
    let barrier = root.join("barrier");
    let ignored = if ignore_physical {
      FsWatcherIgnored::Path(physical_virtual.to_string())
    } else {
      FsWatcherIgnored::None
    };
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(30_000),
        ..Default::default()
      },
      ignored,
    );
    let events = Events::default();
    let intern = |p: &Utf8Path| InternedPath::from(p);
    let empty = std::iter::empty;
    watcher
      .watch(
        (empty(), empty()),
        (std::iter::once(intern(&alias)), empty()),
        ([intern(&ready), intern(&barrier)].into_iter(), empty()),
        SystemTime::now(),
        Box::new(events.clone()),
        Box::new(events.clone()),
      )
      .await;

    flush(&watcher, &ready).await;
    watcher.take_aggregated();

    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;
    events.0.lock().expect("context removals").clear();

    watcher.trigger_event(&intern(&logical_virtual), FsEventKind::Change);
    flush(&watcher, &barrier).await;
    assert!(watcher.peek_aggregated().0.contains(alias.as_str()));
    watcher.take_aggregated();
    events.0.lock().expect("context removals").clear();

    watcher
      .watch(
        (empty(), empty()),
        (std::iter::once(intern(&ctx)), empty()),
        (empty(), empty()),
        build_start,
        Box::new(events.clone()),
        Box::new(events.clone()),
      )
      .await;
    flush(&watcher, &barrier).await;
    let (changed, removed) = watcher.peek_aggregated();
    assert!(
      !changed.contains(ctx.as_str()) && !removed.contains(ctx.as_str()),
      "attaching ctx must stay quiet (ignore_physical={ignore_physical}): {changed:?} / {removed:?}"
    );
    assert!(events.0.lock().expect("context removals").is_empty());

    watcher.take_aggregated();
    fs::write(ctx.join("real.js"), "ok").expect("write real.js");
    tokio::time::timeout(Duration::from_secs(5), async {
      loop {
        let (c, _) = watcher.peek_aggregated();
        if c.contains(alias.as_str()) && c.contains(ctx.as_str()) {
          break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
      }
    })
    .await
    .expect("real disk write notifies both alias and ctx");

    watcher.close().await.expect("close watcher");
  }
}
