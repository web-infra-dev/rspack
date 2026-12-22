use std::{fs, time::Duration};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::testing::DirectoryAnalyzer;

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn failed_root_switch_keeps_the_previous_watch_until_retry() {
  let tmp = tempfile::tempdir().unwrap();
  let base = tmp.path().canonicalize().unwrap().assert_utf8();
  let old = base.join("old");
  let new = base.join("new");
  fs::create_dir(&old).unwrap();
  let sibling = InternedPath::from(old.join("sibling.js"));
  let target = InternedPath::from(new.join("index.js"));
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      (vec![sibling.clone(), target.clone()], vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .unwrap();
  let mut watch = analyzer.recursive_root_watcher();
  let mut check_watch = async |file: InternedPath| {
    fs::write(&file, "updated").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
      loop {
        let events = analyzer.next_events().await;
        if events.iter().any(|(path, _)| path == &file) {
          break;
        }
      }
    })
    .await
    .unwrap_or_else(|_| panic!("missing event for {file}"));
  };

  watch(old.into()).unwrap();
  assert!(watch(new.as_path().into()).is_err());
  check_watch(sibling).await;

  fs::create_dir(&new).unwrap();
  watch(new.into()).unwrap();
  check_watch(target).await;
}
