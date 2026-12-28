use std::time::Duration;

use rspack_paths::InternedPath;
use rspack_util::sort::SortExt;
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

pub(super) async fn assert_context_removal(
  analyzer: &mut DirectoryAnalyzer,
  path: &InternedPath,
  changed_contexts: &[&InternedPath],
  removed_dependency: bool,
  timeout: Duration,
) {
  let expected_raw: Vec<_> = removed_dependency
    .then(|| (path.clone(), FsEventKind::Remove))
    .into_iter()
    .collect();
  let mut expected_dependencies = expected_raw.clone();
  expected_dependencies.extend(
    changed_contexts
      .iter()
      .map(|&dir| (dir.clone(), FsEventKind::Change)),
  );

  // A directory and its parent can observe the same removal in either order.
  let mut raw = Vec::new();
  let mut contexts = Vec::new();
  let mut dependencies = Vec::new();
  tokio::time::timeout(timeout, async {
    while contexts.is_empty()
      || raw.len() < expected_raw.len()
      || dependencies.len() < expected_dependencies.len()
    {
      let batch = analyzer.next_event_batch().await;
      contexts.extend(batch.context_removal);
      raw.extend(batch.raw);
      dependencies.extend(batch.dependencies);
    }
  })
  .await
  .expect("receive all notifications for the removal");

  assert_eq!(contexts, std::slice::from_ref(path));
  assert_eq!(raw, expected_raw);
  dependencies.sort_insertion_by(|a, b| a.0.cmp(&b.0));
  expected_dependencies.sort_insertion_by(|a, b| a.0.cmp(&b.0));
  assert_eq!(dependencies, expected_dependencies);
}
