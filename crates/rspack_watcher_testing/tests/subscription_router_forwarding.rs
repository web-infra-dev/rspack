use std::{
  fs,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{FsEventKind, TimeInfoEntry, testing::DirectoryAnalyzer};

fn intern(path: impl AsRef<rspack_paths::Utf8Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

#[tokio::test]
async fn multi_parent_forward_routes_changes_and_removals_to_all_contexts() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app_a = root.join("app-a");
  let app_b = root.join("app-b");
  let shared = root.join("packages/shared");
  let util = shared.join("util.js");
  fs::create_dir_all(&app_a).expect("app-a");
  fs::create_dir_all(&app_b).expect("app-b");
  fs::create_dir_all(&shared).expect("shared");
  fs::write(&util, "export const v = 1;\n").expect("write util");

  let app_a_p = intern(&app_a);
  let app_b_p = intern(&app_b);
  let shared_p = intern(&shared);
  let util_p = intern(&util);

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      Default::default(),
      (vec![app_a_p.clone(), app_b_p.clone()], vec![]),
      Default::default(),
    )
    .await
    .expect("register contexts");
  analyzer.attach_forward_edge(&app_a_p, &shared_p);
  analyzer.attach_forward_edge(&app_b_p, &shared_p);

  fs::write(&util, "export const v = 2;\n").expect("edit util");
  analyzer.on_injected_event(&util_p, FsEventKind::Change);

  let batch = tokio::time::timeout(Duration::from_secs(3), analyzer.next_event_batch())
    .await
    .expect("change event timeout");
  assert!(
    batch
      .dependencies
      .contains(&(app_a_p.clone(), FsEventKind::Change)),
    "app-a should receive Change, got {:?}",
    batch.dependencies
  );
  assert!(
    batch
      .dependencies
      .contains(&(app_b_p.clone(), FsEventKind::Change)),
    "app-b should receive Change, got {:?}",
    batch.dependencies
  );

  fs::remove_file(&util).expect("remove util");
  analyzer.on_injected_event(&util_p, FsEventKind::Remove);

  let remove_batch = tokio::time::timeout(Duration::from_secs(3), analyzer.next_event_batch())
    .await
    .expect("remove event timeout");
  assert!(
    remove_batch
      .dependencies
      .contains(&(app_a_p.clone(), FsEventKind::Change)),
    "app-a should receive Change on shared file removal, got {:?}",
    remove_batch.dependencies
  );
  assert!(
    remove_batch
      .dependencies
      .contains(&(app_b_p.clone(), FsEventKind::Change)),
    "app-b should receive Change on shared file removal, got {:?}",
    remove_batch.dependencies
  );
}

#[tokio::test]
async fn unwatching_one_parent_preserves_shared_target_for_surviving_parent() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app_a = root.join("app-a");
  let app_b = root.join("app-b");
  let shared = root.join("packages/shared");
  let util = shared.join("util.js");
  fs::create_dir_all(&app_a).expect("app-a");
  fs::create_dir_all(&app_b).expect("app-b");
  fs::create_dir_all(&shared).expect("shared");
  fs::write(&util, "export const v = 1;\n").expect("write util");

  let app_a_p = intern(&app_a);
  let app_b_p = intern(&app_b);
  let shared_p = intern(&shared);
  let util_p = intern(&util);

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      Default::default(),
      (vec![app_a_p.clone(), app_b_p.clone()], vec![]),
      Default::default(),
    )
    .await
    .expect("register contexts");
  analyzer.attach_forward_edge(&app_a_p, &shared_p);
  analyzer.attach_forward_edge(&app_b_p, &shared_p);

  // Unwatch app-b: shared must remain active for app-a.
  analyzer
    .update(
      Default::default(),
      (vec![], vec![app_b_p.clone()]),
      Default::default(),
    )
    .await
    .expect("unwatch app-b");
  {
    let shared_dw = analyzer
      .manager()
      .get(&shared_p)
      .expect("shared DW must survive while app-a still references it");
    assert!(shared_dw.nested_watching);
    assert_eq!(shared_dw.primary_forward_parent(), Some(&app_a_p));
  }

  fs::write(&util, "export const v = 2;\n").expect("edit util");
  analyzer.on_injected_event(&util_p, FsEventKind::Change);

  let batch = tokio::time::timeout(Duration::from_secs(3), analyzer.next_event_batch())
    .await
    .expect("change event timeout");
  assert!(
    batch
      .dependencies
      .contains(&(app_a_p.clone(), FsEventKind::Change)),
    "surviving app-a must still receive Change, got {:?}",
    batch.dependencies
  );
  assert!(
    !batch.dependencies.iter().any(|(p, _)| p == &app_b_p),
    "unwatched app-b must not receive events, got {:?}",
    batch.dependencies
  );

  // Unwatch app-a: in-degree drops to 0 and shared DW must be pruned.
  analyzer
    .update(
      Default::default(),
      (vec![], vec![app_a_p]),
      Default::default(),
    )
    .await
    .expect("unwatch app-a");
  assert!(
    analyzer.manager().get(&shared_p).is_none(),
    "shared DW should be pruned once all parent contexts unwatch"
  );
}

#[tokio::test]
async fn mutual_forward_cycle_terminates_and_notifies_each_context_once() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir_a = root.join("dir-a");
  let dir_b = root.join("dir-b");
  let file_a = dir_a.join("index.js");
  fs::create_dir_all(&dir_a).expect("dir-a");
  fs::create_dir_all(&dir_b).expect("dir-b");
  fs::write(&file_a, "export const x = 1;\n").expect("write file");

  let dir_a_p = intern(&dir_a);
  let dir_b_p = intern(&dir_b);
  let file_a_p = intern(&file_a);

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      Default::default(),
      (vec![dir_a_p.clone(), dir_b_p.clone()], vec![]),
      Default::default(),
    )
    .await
    .expect("register cyclic contexts");
  analyzer.attach_forward_edge(&dir_a_p, &dir_b_p);
  analyzer.attach_forward_edge(&dir_b_p, &dir_a_p);

  fs::write(&file_a, "export const x = 2;\n").expect("edit file");
  analyzer.on_injected_event(&file_a_p, FsEventKind::Change);

  let batch = tokio::time::timeout(Duration::from_secs(3), analyzer.next_event_batch())
    .await
    .expect("cyclic propagation must terminate");
  assert_eq!(
    batch
      .dependencies
      .iter()
      .filter(|(p, _)| p == &dir_a_p)
      .count(),
    1,
    "dir-a should be notified exactly once: {:?}",
    batch.dependencies
  );
  assert_eq!(
    batch
      .dependencies
      .iter()
      .filter(|(p, _)| p == &dir_b_p)
      .count(),
    1,
    "dir-b should be notified exactly once: {:?}",
    batch.dependencies
  );

  // Detaching both edges and unwatching contexts must also terminate cleanly.
  analyzer.detach_forward_edge(&dir_a_p, &dir_b_p);
  analyzer.detach_forward_edge(&dir_b_p, &dir_a_p);
  analyzer
    .update(
      Default::default(),
      (vec![], vec![dir_a_p.clone(), dir_b_p.clone()]),
      Default::default(),
    )
    .await
    .expect("unwatch cyclic contexts");
  assert!(analyzer.manager().get(&dir_a_p).is_none());
  assert!(analyzer.manager().get(&dir_b_p).is_none());
}

#[tokio::test]
async fn time_info_propagates_safe_time_across_non_lexical_forward_edges() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app_a = root.join("app-a");
  let app_b = root.join("app-b");
  let shared = root.join("packages/shared");
  let util = shared.join("util.js");
  fs::create_dir_all(&app_a).expect("app-a");
  fs::create_dir_all(&app_b).expect("app-b");
  fs::create_dir_all(&shared).expect("shared");
  fs::write(&util, "export const t = 1;\n").expect("write util");

  let app_a_p = intern(&app_a);
  let app_b_p = intern(&app_b);
  let shared_p = intern(&shared);
  let util_p = intern(&util);

  let analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      Default::default(),
      (vec![app_a_p.clone(), app_b_p.clone()], vec![]),
      Default::default(),
    )
    .await
    .expect("register contexts");
  analyzer.attach_forward_edge(&app_a_p, &shared_p);
  analyzer.attach_forward_edge(&app_b_p, &shared_p);

  let mtime = SystemTime::now();
  {
    let mut shared_dw = analyzer
      .manager()
      .directories
      .get_mut(&shared_p)
      .expect("shared DW");
    assert!(shared_dw.set_file_time(&util_p, mtime, true, false));
  }

  let (files, dirs) = analyzer.collect_time_info_entries();
  let util_safe_time = files
    .iter()
    .find_map(|(k, v)| match v {
      TimeInfoEntry::Entry { safe_time, .. } if k == util_p.as_str() => Some(*safe_time),
      _ => None,
    })
    .expect("util.js file timestamp");
  assert!(util_safe_time > 0);

  for ctx in [&app_a_p, &app_b_p] {
    let dir_safe_time = dirs
      .iter()
      .find_map(|(k, v)| match v {
        TimeInfoEntry::OnlySafeTimeEntry { safe_time } if k == ctx.as_str() => Some(*safe_time),
        _ => None,
      })
      .expect("context dir timestamp");
    assert!(
      dir_safe_time >= util_safe_time,
      "context {ctx} safe_time ({dir_safe_time}) must reflect shared/util.js ({util_safe_time})"
    );
  }
}
