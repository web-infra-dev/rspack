mod directory_fixture;

use std::fs;

use directory_fixture::Fixture;
use notify::{EventKind, event::RemoveKind};
use rspack_watcher::FsEventKind::{Change, Create, Remove};

#[tokio::test]
async fn nested_removal_reaches_the_ancestor_once() {
  for relative in ["b", "a/b"] {
    for (file, missing) in [(false, false), (true, false), (false, true)] {
      let mut f = Fixture::new(relative);
      let entry = [&f.dir];
      let files = if file { &entry[..] } else { &[] };
      let missing = if missing { &entry[..] } else { &[] };
      f.watch(files, &[&f.parent, &f.dir], missing).await;

      fs::remove_dir(&f.dir).expect("remove child");
      f.notify(&f.dir, EventKind::Remove(RemoveKind::Folder));
      f.send_marker();

      let batch = f.next_batch().await;
      assert_eq!(batch.raw, [(f.dir.clone(), Remove)]);
      assert_eq!(batch.context_removal.as_ref(), Some(&f.dir));
      assert_eq!(batch.dependencies.len(), 2);
      assert!(batch.dependencies.contains(&(f.dir.clone(), Remove)));
      assert!(batch.dependencies.contains(&(f.parent.clone(), Change)));

      let next = f.next_batch().await;
      assert_eq!(next.context_removal, None);
      assert_eq!(next.raw, [(f.marker, Create)]);
    }
  }
}

#[tokio::test]
async fn removing_the_root_reports_directly_watched_descendants() {
  let mut f = Fixture::new("a/b");
  f.watch(&[], &[&f.parent, &f.dir], &[]).await;
  fs::remove_dir_all(&f.parent).expect("remove tree");
  f.notify(&f.parent, EventKind::Remove(RemoveKind::Folder));

  let batch = f.next_batch().await;
  assert_eq!(batch.context_removal, None);
  assert_eq!(batch.dependencies.len(), 2);
  assert!(batch.dependencies.contains(&(f.parent, Remove)));
  assert!(batch.dependencies.contains(&(f.dir, Remove)));
}
