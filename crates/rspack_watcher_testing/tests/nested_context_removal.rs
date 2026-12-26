use std::{
  fs,
  time::{Duration, SystemTime},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, RemoveKind},
};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{
  FsEventKind::{Change, Create, Remove},
  testing::{AnalyzedEvents, DirectoryAnalyzer},
};

async fn next_batch(analyzer: &mut DirectoryAnalyzer) -> AnalyzedEvents {
  tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("expected a watcher event")
}

async fn watch_contexts(
  src: &InternedPath,
  child: &InternedPath,
  file: bool,
  missing: bool,
) -> DirectoryAnalyzer {
  fs::create_dir_all(child).expect("create nested directory");
  let analyzer = DirectoryAnalyzer::default();
  let entry = |enabled: bool| (enabled.then(|| child.clone()).into_iter().collect(), vec![]);
  analyzer
    .update(
      entry(file),
      (vec![src.clone(), child.clone()], vec![]),
      entry(missing),
    )
    .await
    .expect("watch both contexts");
  analyzer.scan(SystemTime::now() + Duration::from_secs(60));
  analyzer
    .update(Default::default(), Default::default(), Default::default())
    .await
    .expect("finish scan");
  analyzer
}

fn remove_event(path: &InternedPath) -> Event {
  Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(path.as_std_path().to_owned())
}

#[tokio::test]
async fn nested_removal_reaches_the_ancestor_once() {
  for relative in ["b", "a/b"] {
    for (file, missing) in [(false, false), (true, false), (false, true)] {
      let tmp = tempfile::tempdir().expect("create fixture");
      let root = tmp
        .path()
        .canonicalize()
        .expect("resolve fixture")
        .assert_utf8();
      let src = InternedPath::from(root.join("src"));
      let child = InternedPath::from(src.join(relative));
      let marker = InternedPath::from(src.join("marker.js"));
      let mut analyzer = watch_contexts(&src, &child, file, missing).await;

      fs::remove_dir(&child).expect("remove child");
      analyzer.on_native_event(remove_event(&child));
      // The marker is processed after the parent finishes checking the removed entry.
      fs::write(&marker, "").expect("create marker");
      analyzer.on_native_event(
        Event::new(EventKind::Create(CreateKind::File)).add_path(marker.as_std_path().to_owned()),
      );

      let batch = next_batch(&mut analyzer).await;
      assert_eq!(batch.raw, [(child.clone(), Remove)]);
      assert_eq!(batch.context_removal.as_ref(), Some(&child));
      assert_eq!(batch.dependencies.len(), 2);
      assert!(batch.dependencies.contains(&(child, Remove)));
      assert!(batch.dependencies.contains(&(src, Change)));

      let next = next_batch(&mut analyzer).await;
      assert_eq!(next.context_removal, None);
      assert_eq!(next.raw, [(marker, Create)]);
    }
  }
}

#[tokio::test]
async fn removing_the_root_reports_directly_watched_descendants() {
  let tmp = tempfile::tempdir().expect("create fixture");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let src = InternedPath::from(root.join("src"));
  let child = InternedPath::from(src.join("a/b"));
  let mut analyzer = watch_contexts(&src, &child, false, false).await;

  fs::remove_dir_all(&src).expect("remove tree");
  analyzer.on_native_event(remove_event(&src));
  let batch = next_batch(&mut analyzer).await;
  assert_eq!(batch.context_removal, None);
  assert_eq!(batch.dependencies.len(), 2);
  assert!(batch.dependencies.contains(&(src, Remove)));
  assert!(batch.dependencies.contains(&(child, Remove)));
}
