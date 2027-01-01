use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, ModifyKind, RemoveKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_watcher::{FsEventKind, FsWatcherIgnored, TimeInfoEntry, testing::DirectoryAnalyzer};

fn signal(analyzer: &DirectoryAnalyzer, path: &Utf8Path, kind: EventKind) {
  analyzer.on_native_event(Event::new(kind).add_path(path.as_std_path().to_path_buf()));
}

async fn wait_for(analyzer: &mut DirectoryAnalyzer, paths: &[(&Utf8Path, FsEventKind)]) {
  let mut pending = paths.to_vec();
  tokio::time::timeout(Duration::from_secs(5), async {
    while !pending.is_empty() {
      let batch = analyzer.next_events().await;
      pending.retain(|(path, kind)| !batch.iter().any(|(p, k)| p.as_path() == *path && k == kind));
    }
  })
  .await
  .unwrap_or_else(|_| panic!("missing notifications: {pending:?}"));
}

#[tokio::test]
async fn one_native_removal_checks_one_entry_for_both_subscriptions() {
  let temp = tempfile::tempdir().unwrap();
  let parent = temp.path().canonicalize().unwrap().assert_utf8();
  let child = parent.join("child");
  fs::create_dir(&child).unwrap();
  let checks = Arc::new(AtomicUsize::new(0));
  let observed = checks.clone();
  let target = child.to_string();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    if path == target {
      observed.fetch_add(1, Ordering::SeqCst);
    }
    Box::pin(async { false })
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  for path in [&parent, &child] {
    analyzer
      .register_and_scan_context(InternedPath::from(path.as_path()), SystemTime::now())
      .await
      .unwrap();
  }
  checks.store(0, Ordering::SeqCst);
  fs::remove_dir(&child).unwrap();
  signal(&analyzer, &child, EventKind::Remove(RemoveKind::Folder));
  wait_for(
    &mut analyzer,
    &[
      (&child, FsEventKind::Remove),
      (&parent, FsEventKind::Change),
    ],
  )
  .await;
  assert_eq!(checks.load(Ordering::SeqCst), 1);

  let staged = parent.join("stage");
  fs::create_dir(&staged).unwrap();
  fs::rename(staged, &child).unwrap();
  signal(
    &analyzer,
    &child,
    EventKind::Modify(ModifyKind::Name(RenameMode::To)),
  );
  wait_for(
    &mut analyzer,
    &[
      (&parent, FsEventKind::Change),
      (&child, FsEventKind::Change),
    ],
  )
  .await;
  let leaf = child.join("new.js");
  fs::write(&leaf, "edit").unwrap();
  signal(&analyzer, &leaf, EventKind::Create(CreateKind::File));
  wait_for(
    &mut analyzer,
    &[
      (&parent, FsEventKind::Change),
      (&child, FsEventKind::Change),
    ],
  )
  .await;
}

#[tokio::test]
async fn replacing_an_ancestor_reconciles_retained_and_missing_descendants() {
  let temp = tempfile::tempdir().unwrap();
  let base = temp.path().canonicalize().unwrap().assert_utf8();
  let root = base.join("src");
  let top = root.join("config");
  let nested = "part/".repeat(32);
  let kept = top.join(&nested).join("kept");
  let gone = top.join(&nested).join("gone");
  let old = kept.join("old.js");
  let new = kept.join("new.js");
  let staged = base.join("stage");
  fs::create_dir_all(&kept).unwrap();
  fs::create_dir_all(&gone).unwrap();
  fs::write(&old, "old").unwrap();
  let replacement = staged.join(&nested).join("kept");
  fs::create_dir_all(&replacement).unwrap();
  fs::write(replacement.join("new.js"), "new").unwrap();
  let mut analyzer = DirectoryAnalyzer::default();
  for path in [&root, &kept, &gone] {
    analyzer
      .register_and_scan_context(InternedPath::from(path.as_path()), SystemTime::now())
      .await
      .unwrap();
  }
  fs::rename(&top, base.join("moved")).unwrap();
  fs::rename(&staged, &top).unwrap();
  signal(&analyzer, &top, EventKind::Remove(RemoveKind::Folder));
  wait_for(
    &mut analyzer,
    &[
      (&root, FsEventKind::Change),
      (&kept, FsEventKind::Change),
      (&gone, FsEventKind::Remove),
    ],
  )
  .await;
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let (files, dirs) = analyzer.collect_time_info_entries();
      if files
        .iter()
        .any(|(p, e)| p == new.as_str() && matches!(e, TimeInfoEntry::Entry { .. }))
        && !files
          .iter()
          .any(|(p, e)| p == old.as_str() && matches!(e, TimeInfoEntry::Entry { .. }))
        && dirs
          .iter()
          .any(|(p, e)| p == gone.as_str() && matches!(e, TimeInfoEntry::Null))
      {
        break;
      }
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  })
  .await
  .expect("new tree replaces the old snapshot");
  let leaf = kept.join("later.js");
  fs::write(&leaf, "edit").unwrap();
  signal(&analyzer, &leaf, EventKind::Create(CreateKind::File));
  wait_for(
    &mut analyzer,
    &[(&root, FsEventKind::Change), (&kept, FsEventKind::Change)],
  )
  .await;
}
