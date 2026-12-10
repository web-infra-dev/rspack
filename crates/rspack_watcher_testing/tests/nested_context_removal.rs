use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq)]
enum UndelayedEvent {
  Change(String),
  Remove(String),
  ContextRemove(String),
}

#[derive(Debug)]
struct AggregatedBatch {
  changed: FxHashSet<String>,
  deleted: FxHashSet<String>,
}

#[derive(Clone)]
struct Handlers {
  agg_tx: mpsc::UnboundedSender<AggregatedBatch>,
  raw_events: Arc<Mutex<Vec<UndelayedEvent>>>,
}

impl Handlers {
  fn pair() -> (
    Self,
    mpsc::UnboundedReceiver<AggregatedBatch>,
    Arc<Mutex<Vec<UndelayedEvent>>>,
  ) {
    let (agg_tx, rx) = mpsc::unbounded_channel();
    let raw_events = Arc::new(Mutex::new(Vec::new()));
    let handlers = Self {
      agg_tx,
      raw_events: Arc::clone(&raw_events),
    };
    (handlers, rx, raw_events)
  }
}

impl EventAggregateHandler for Handlers {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let _ = self.agg_tx.send(AggregatedBatch { changed, deleted });
  }
}

impl EventHandler for Handlers {
  fn on_change(&self, file: String) -> rspack_error::Result<()> {
    self
      .raw_events
      .lock()
      .expect("raw poisoned")
      .push(UndelayedEvent::Change(file));
    Ok(())
  }

  fn on_delete(&self, file: String) -> rspack_error::Result<()> {
    self
      .raw_events
      .lock()
      .expect("raw poisoned")
      .push(UndelayedEvent::Remove(file));
    Ok(())
  }

  fn on_context_remove(&self, file: String) -> rspack_error::Result<()> {
    self
      .raw_events
      .lock()
      .expect("raw poisoned")
      .push(UndelayedEvent::ContextRemove(file));
    Ok(())
  }
}

fn set_modified(path: &Path, mtime: SystemTime) {
  let mut options = fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    options.write(true).custom_flags(0x0200_0000);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(path)
    .expect("open fixture")
    .set_modified(mtime)
    .expect("age fixture mtime");
}

#[tokio::test]
async fn nested_context_removal_with_inner_file_or_missing_never_emits_dir_remove() {
  for (follow_symlinks, watch_as_missing) in [(true, false), (true, true), (false, false)] {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let child = src.join("child");
    let inside = child.join("inside.js");
    fs::create_dir_all(&child).expect("create nested child");
    fs::write(&inside, "0").expect("write inside.js");
    let past = SystemTime::now() - Duration::from_secs(10);
    for path in [&inside, &child, &src] {
      set_modified(path, past);
    }

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let src_p = InternedPath::from(src.clone());
    let child_p = InternedPath::from(child.clone());
    let inside_p = InternedPath::from(inside.clone());
    let src_str = src.as_str().to_owned();
    let child_str = child.as_str().to_owned();
    let inside_str = inside.as_str().to_owned();

    let (handlers, mut rx, raw_events) = Handlers::pair();
    let files = if watch_as_missing {
      vec![]
    } else {
      vec![inside_p.clone()]
    };
    let missing = if watch_as_missing {
      vec![inside_p.clone()]
    } else {
      vec![]
    };
    watcher
      .watch(
        (files.into_iter(), std::iter::empty()),
        (vec![src_p, child_p].into_iter(), std::iter::empty()),
        (missing.into_iter(), std::iter::empty()),
        SystemTime::now(),
        Box::new(handlers.clone()),
        Box::new(handlers),
      )
      .await;

    let scan_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
      let (file_ti, dir_ti) = watcher.collect_time_info_entries();
      if file_ti.iter().any(|(k, _)| k == &inside_str)
        && dir_ti.iter().any(|(k, _)| k == &child_str)
      {
        break;
      }
      assert!(
        tokio::time::Instant::now() < scan_deadline,
        "timed out waiting for initial scan"
      );
      tokio::time::sleep(Duration::from_millis(20)).await;
    }

    tokio::time::sleep(Duration::from_millis(100)).await;
    {
      raw_events.lock().expect("raw poisoned").clear();
    }
    while rx.try_recv().is_ok() {}

    fs::remove_dir_all(&child).expect("remove child dir");
    watcher.trigger_event(&inside_p, FsEventKind::Remove);

    let mut all_changed = FxHashSet::default();
    let mut all_deleted = FxHashSet::default();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(all_changed.contains(&src_str) && all_deleted.contains(&inside_str)) {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      let batch = tokio::time::timeout(remaining, rx.recv())
        .await
        .unwrap_or_else(|_| {
          panic!(
            "timed out ({follow_symlinks}, {watch_as_missing}): changed={all_changed:?} deleted={all_deleted:?} raw={:?}",
            raw_events.lock().expect("raw poisoned")
          )
        })
        .expect("channel closed");
      all_changed.extend(batch.changed);
      all_deleted.extend(batch.deleted);
    }

    assert!(!all_deleted.contains(&child_str), "{all_deleted:?}");
    let raw = raw_events.lock().expect("raw poisoned").clone();
    assert!(raw.contains(&UndelayedEvent::Remove(inside_str)), "{raw:?}");
    assert!(!raw.contains(&UndelayedEvent::Remove(child_str)), "{raw:?}");

    watcher.close().await.expect("close watcher");
  }
}
