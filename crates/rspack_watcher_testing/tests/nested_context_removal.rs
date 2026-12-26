mod directory_fixture;

use std::fs;

use directory_fixture::Fixture;
use notify::{EventKind, event::RemoveKind};
use rspack_watcher::FsEventKind::{Change, Create, Remove};

#[tokio::test]
async fn ancestor_context_reports_each_nested_removal_once() {
  for relative in ["b", "a/b"] {
    for (file, missing) in [(false, false), (true, false), (false, true)] {
      let mut f = Fixture::new(relative);
      let entry = [&f.dir];
      let paths = |enabled| if enabled { entry.as_slice() } else { &[] };
      f.watch(paths(file), &[&f.parent, &f.dir], paths(missing))
        .await;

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
async fn root_removal_includes_explicitly_watched_descendants() {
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

#[tokio::test]
async fn overlapping_subscriptions_share_one_removal_despite_an_earlier_stat() {
  let mut f = Fixture::new("d");
  f.watch(&[&f.dir], &[&f.parent, &f.dir], &[]).await;

  fs::remove_dir(&f.dir).expect("remove child");
  f.analyzer.on_removal_during_directory_stat(&f.dir);
  f.send_marker();

  let batch = f.next_batch().await;
  assert_eq!(batch.raw, [(f.dir.clone(), Remove)]);
  assert_eq!(batch.context_removal.as_ref(), Some(&f.dir));
  let next = f.next_batch().await;
  assert_eq!(next.raw, [(f.marker, Create)]);
  assert_eq!(next.context_removal, None);
}
