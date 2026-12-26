use std::time::Duration;

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  FsEventKind::{Change, Create, Remove},
  testing::pending_executor_snapshots,
};

#[tokio::test]
async fn paused_executor_keeps_only_the_latest_state_across_dispatches() {
  let path = InternedPath::from("config");
  let events = [Remove, Change, Remove, Create].map(|kind| (path.clone(), kind));
  let snapshots = tokio::time::timeout(Duration::from_secs(5), pending_executor_snapshots(events))
    .await
    .expect("executor should deliver each raw event while paused");

  let config: FxHashSet<_> = [path.as_str().to_owned()].into_iter().collect();
  let removed_only = (FxHashSet::default(), config.clone());
  let changed_only = (config, FxHashSet::default());
  assert_eq!(
    snapshots,
    [
      removed_only.clone(),
      changed_only.clone(),
      removed_only,
      changed_only
    ]
  );
}
