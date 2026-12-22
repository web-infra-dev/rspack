use super::*;

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn rewatch_after_replacing_symlink_target_parent() {
  let (_temp, root) = setup_fixture();
  let parent = root.join("external");
  let target = parent.join("pkg");
  let link = root.join("app/link");
  fs::create_dir_all(&target).expect("create target");
  fs::create_dir(root.join("app")).expect("create app");
  symlink(&target, &link).expect("link directory");

  let paths = || vec![InternedPath::from(&link)];
  for (dirs, missing) in [(paths(), vec![]), (vec![], paths())] {
    let mut harness = WatchHarness::new(true, FsWatcherIgnored::None);
    let start = SystemTime::now() + Duration::from_secs(60);
    let (mut rx, _) = harness.watch_set(vec![], paths(), vec![], start).await;
    fs::remove_dir(&target).expect("remove target");
    wait_for_batch(&mut rx, |b| b.deleted.contains(link.as_str())).await;
    fs::remove_dir(&parent).expect("remove parent");
    fs::create_dir(&parent).expect("replace parent");

    let (mut rx, _) = harness.watch_set(vec![], dirs, missing, start).await;
    fs::create_dir(&target).expect("restore target");
    wait_for_batch(&mut rx, |b| b.changed.contains(link.as_str())).await;
    harness.close().await;
  }
}
