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
async fn injected_virtual_file_under_directly_watched_symlink_dir_invalidates_alias() {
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

  let virtual_file = alias.join("virtual.js");
  let nested_virtual_file = alias.join("nested").join("virtual.js");
  let ready = root.join("ready");
  let barrier = root.join("barrier");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(30_000),
      ..Default::default()
    },
    FsWatcherIgnored::None,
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
  events.0.lock().expect("context removals").clear();

  watcher.trigger_event(&intern(&virtual_file), FsEventKind::Change);
  flush(&watcher, &barrier).await;
  let (changed, removed) = watcher.peek_aggregated();
  assert!(
    changed.contains(alias.as_str()),
    "expected directly watched symlink dir {alias} in changed={changed:?}, removed={removed:?}"
  );
  assert_eq!(
    *events.0.lock().expect("context removals"),
    [virtual_file.to_string()],
    "raw context removal must preserve logical path"
  );

  watcher.take_aggregated();
  events.0.lock().expect("context removals").clear();
  watcher.trigger_event(&intern(&nested_virtual_file), FsEventKind::Change);
  flush(&watcher, &barrier).await;
  let (changed, removed) = watcher.peek_aggregated();
  assert!(
    changed.contains(alias.as_str()),
    "expected directly watched symlink dir {alias} for nested virtual file in changed={changed:?}, removed={removed:?}"
  );
  assert_eq!(
    *events.0.lock().expect("context removals"),
    [nested_virtual_file.to_string()],
    "nested virtual file raw context removal must preserve logical path"
  );
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn injected_virtual_file_under_symlink_dir_does_not_invalidate_shared_physical_dir() {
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

  let virtual_file = alias.join("virtual.js");
  let ready = root.join("ready");
  let barrier = root.join("barrier");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(30_000),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let events = Events::default();
  let intern = |p: &Utf8Path| InternedPath::from(p);
  let empty = std::iter::empty;
  watcher
    .watch(
      (empty(), empty()),
      ([intern(&alias), intern(&ctx)].into_iter(), empty()),
      ([intern(&ready), intern(&barrier)].into_iter(), empty()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  flush(&watcher, &ready).await;
  watcher.take_aggregated();
  events.0.lock().expect("context removals").clear();

  watcher.trigger_event(&intern(&virtual_file), FsEventKind::Change);
  flush(&watcher, &barrier).await;
  let (changed, removed) = watcher.peek_aggregated();
  watcher.close().await.expect("close watcher");
  assert!(
    changed.contains(alias.as_str()),
    "expected alias invalidated: changed={changed:?}, removed={removed:?}"
  );
  assert!(
    !changed.contains(ctx.as_str()),
    "physical dir ctx must not be invalidated by logical alias injection: changed={changed:?}"
  );
  assert_eq!(
    *events.0.lock().expect("context removals"),
    [virtual_file.to_string()]
  );
}

#[tokio::test]
async fn ignoring_physical_virtual_file_does_not_suppress_directly_watched_symlink_dir() {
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

  let logical_virtual = alias.join("virtual.js");
  let physical_virtual = ctx.join("virtual.js");
  let ready = root.join("ready");
  let barrier = root.join("barrier");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(30_000),
      ..Default::default()
    },
    FsWatcherIgnored::Path(physical_virtual.to_string()),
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
  events.0.lock().expect("context removals").clear();

  watcher.trigger_event(&intern(&logical_virtual), FsEventKind::Change);
  flush(&watcher, &barrier).await;
  let (changed, removed) = watcher.peek_aggregated();
  watcher.close().await.expect("close watcher");
  assert!(
    changed.contains(alias.as_str()),
    "expected alias invalidated even when physical path is ignored: changed={changed:?}, removed={removed:?}"
  );
  assert_eq!(
    *events.0.lock().expect("context removals"),
    [logical_virtual.to_string()]
  );
}

#[tokio::test]
async fn injected_virtual_file_under_nested_symlink_dir_notifies_alias_once_without_ancestor() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let app = root.join("app");
  let alias = app.join("alias");
  fs::create_dir(&ctx).expect("create ctx");
  fs::create_dir(&app).expect("create app");
  symlink(&ctx, &alias).expect("symlink app/alias -> ctx");

  let virtual_file = alias.join("virtual.js");
  let physical_virtual = ctx.join("virtual.js");
  let ready = root.join("ready");
  let barrier = root.join("barrier");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(30_000),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let events = Events::default();
  let intern = |p: &Utf8Path| InternedPath::from(p);
  let empty = std::iter::empty;
  watcher
    .watch(
      (std::iter::once(intern(&physical_virtual)), empty()),
      ([intern(&app), intern(&alias)].into_iter(), empty()),
      ([intern(&ready), intern(&barrier)].into_iter(), empty()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  flush(&watcher, &ready).await;
  watcher.take_aggregated();
  events.0.lock().expect("context removals").clear();

  watcher.trigger_event(&intern(&virtual_file), FsEventKind::Change);
  flush(&watcher, &barrier).await;
  let (changed, removed) = watcher.peek_aggregated();
  watcher.close().await.expect("close watcher");
  assert!(
    changed.contains(alias.as_str()),
    "expected app/alias invalidated: changed={changed:?}, removed={removed:?}"
  );
  assert!(
    !changed.contains(app.as_str()),
    "ancestor app must not be invalidated when app/alias is directly watched: changed={changed:?}"
  );
  assert!(
    removed.contains(physical_virtual.as_str()),
    "physical file subscription must still be notified: changed={changed:?}, removed={removed:?}"
  );
  assert_eq!(
    *events.0.lock().expect("context removals"),
    [virtual_file.to_string()],
    "raw context removal must fire exactly once with logical path"
  );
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
    // Age ctx so attaching ctx later with build_start must not report outdated.
    fs::File::open(&ctx)
      .expect("open ctx")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
      .expect("age ctx");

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
    let (changed, _) = watcher.peek_aggregated();
    assert!(
      changed.contains(alias.as_str()),
      "expected alias invalidated (ignore_physical={ignore_physical}): {changed:?}"
    );
    watcher.take_aggregated();
    events.0.lock().expect("context removals").clear();

    // Attaching physical dir ctx with build_start must not emit spurious outdated change.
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
      "attaching ctx must stay quiet after virtual alias injection (ignore_physical={ignore_physical}): changed={changed:?}, removed={removed:?}"
    );
    assert!(
      events.0.lock().expect("context removals").is_empty(),
      "unexpected raw context removals on ctx attach"
    );

    // Real disk write inside ctx must still notify both alias and ctx.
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
