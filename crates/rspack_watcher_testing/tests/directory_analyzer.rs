use std::{collections::HashSet, fs, time::Duration};

use notify::{Event, EventKind, RecursiveMode, event::Flag};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};
use tempfile::TempDir;

fn empty() -> (Vec<InternedPath>, Vec<InternedPath>) {
  (vec![], vec![])
}

fn added(path: &InternedPath) -> (Vec<InternedPath>, Vec<InternedPath>) {
  (vec![path.clone()], vec![])
}

fn removed(path: &InternedPath) -> (Vec<InternedPath>, Vec<InternedPath>) {
  (vec![], vec![path.clone()])
}

fn assert_patterns(analyzer: &DirectoryAnalyzer, expected: Vec<(InternedPath, RecursiveMode)>) {
  let actual: HashSet<_> = analyzer.analyze().into_iter().collect();
  assert_eq!(actual, expected.into_iter().collect::<HashSet<_>>());
}

async fn next_events(analyzer: &mut DirectoryAnalyzer) -> Vec<(InternedPath, FsEventKind)> {
  tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("the event processor should report the dependency change")
}

#[tokio::test]
async fn test_shared_pattern_survives_until_the_last_dependency_is_removed() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let a = InternedPath::from(base.join("a.js"));
  let b = InternedPath::from(base.join("b.js"));
  fs::write(&a, "a").expect("create a.js");
  fs::write(&b, "b").expect("create b.js");
  let analyzer = DirectoryAnalyzer::default();
  let expected = vec![(InternedPath::from(base), RecursiveMode::NonRecursive)];

  analyzer
    .update((vec![a.clone(), b.clone()], vec![]), empty(), empty())
    .await
    .expect("register files");
  assert_patterns(&analyzer, expected.clone());
  assert_patterns(&analyzer, expected.clone());

  analyzer
    .update(removed(&a), empty(), empty())
    .await
    .expect("remove a.js");
  assert_patterns(&analyzer, expected.clone());
  analyzer
    .update(empty(), empty(), empty())
    .await
    .expect("empty update");
  assert_patterns(&analyzer, expected);

  analyzer
    .update(removed(&b), empty(), empty())
    .await
    .expect("remove b.js");
  assert_patterns(&analyzer, vec![]);
  analyzer
    .update(empty(), empty(), empty())
    .await
    .expect("empty update");
  assert_patterns(&analyzer, vec![]);
}

#[tokio::test]
async fn test_path_stays_watched_while_another_subscription_set_references_it() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let path = InternedPath::from(base.join("a.js"));
  let analyzer = DirectoryAnalyzer::default();
  let expected = vec![(InternedPath::from(base), RecursiveMode::NonRecursive)];

  analyzer
    .update(added(&path), empty(), added(&path))
    .await
    .expect("register in two sets");
  assert_patterns(&analyzer, expected.clone());
  analyzer
    .update(removed(&path), empty(), empty())
    .await
    .expect("remove file subscription");
  assert_patterns(&analyzer, expected);
  analyzer
    .update(empty(), empty(), removed(&path))
    .await
    .expect("remove missing subscription");
  assert_patterns(&analyzer, vec![]);
}

#[tokio::test]
async fn test_invalidation_recomputes_the_existing_ancestor_and_watch_mode() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let parent = InternedPath::from(base.join("new"));
  let nested = InternedPath::from(base.join("new/nested"));
  let missing = InternedPath::from(base.join("new/nested/a.js"));
  let analyzer = DirectoryAnalyzer::default();
  let original = vec![(InternedPath::from(base), RecursiveMode::NonRecursive)];

  analyzer
    .update(empty(), empty(), added(&missing))
    .await
    .expect("register missing path");
  assert_patterns(&analyzer, original.clone());

  fs::create_dir_all(&nested).expect("create nearer ancestor");
  analyzer.invalidate_path(&parent);
  analyzer
    .update(empty(), empty(), empty())
    .await
    .expect("empty update");
  assert_patterns(&analyzer, vec![(nested, RecursiveMode::NonRecursive)]);

  fs::remove_dir_all(&parent).expect("remove nearer ancestor");
  analyzer.invalidate_path(&parent);
  analyzer
    .update(empty(), empty(), empty())
    .await
    .expect("empty update");
  assert_patterns(&analyzer, original);
}

#[tokio::test]
async fn test_missing_to_files_migration_refreshes_the_pattern() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let parent = InternedPath::from(base.join("new"));
  let path = InternedPath::from(base.join("new/a.js"));
  let analyzer = DirectoryAnalyzer::default();

  analyzer
    .update(empty(), empty(), added(&path))
    .await
    .expect("register missing path");
  assert_patterns(
    &analyzer,
    vec![(InternedPath::from(base), RecursiveMode::NonRecursive)],
  );
  fs::create_dir(&parent).expect("create parent");
  fs::write(&path, "hello").expect("create dependency");
  analyzer
    .update(added(&path), empty(), removed(&path))
    .await
    .expect("migrate to files");
  assert_patterns(&analyzer, vec![(parent, RecursiveMode::NonRecursive)]);
}

#[tokio::test]
async fn test_missing_to_context_migration_refreshes_the_pattern() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let context = InternedPath::from(base.join("ctx"));
  let analyzer = DirectoryAnalyzer::default();

  analyzer
    .update(empty(), empty(), added(&context))
    .await
    .expect("register missing context");
  assert_patterns(
    &analyzer,
    vec![(InternedPath::from(base), RecursiveMode::NonRecursive)],
  );
  fs::create_dir(&context).expect("create context");
  analyzer
    .update(empty(), added(&context), removed(&context))
    .await
    .expect("migrate to contexts");
  assert_patterns(&analyzer, vec![(context, RecursiveMode::NonRecursive)]);
}

#[tokio::test]
async fn test_inferred_context_removal_refreshes_the_pattern() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let context = InternedPath::from(base.join("ctx"));
  let child = InternedPath::from(base.join("ctx/a.js"));
  fs::create_dir(&context).expect("create context");
  fs::write(&child, "hello").expect("create child");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(empty(), added(&context), empty())
    .await
    .expect("register context");
  assert_patterns(
    &analyzer,
    vec![(context.clone(), RecursiveMode::NonRecursive)],
  );

  fs::remove_dir_all(&context).expect("remove context");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(notify::event::RemoveKind::File))
      .add_path(child.as_std_path().to_path_buf()),
  );
  assert!(
    next_events(&mut analyzer)
      .await
      .contains(&(context, FsEventKind::Remove))
  );
  analyzer
    .update(empty(), empty(), empty())
    .await
    .expect("empty update");
  assert_patterns(
    &analyzer,
    vec![(InternedPath::from(base), RecursiveMode::NonRecursive)],
  );
}

async fn assert_scan_appearance_refreshes_context(background_scan: bool) {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let context = InternedPath::from(base.join("ctx"));
  let child = InternedPath::from(base.join("ctx/a.js"));
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(empty(), added(&context), empty())
    .await
    .expect("register absent context");
  assert_patterns(
    &analyzer,
    vec![(InternedPath::from(base), RecursiveMode::NonRecursive)],
  );
  fs::create_dir(&context).expect("create context after analysis");
  fs::write(&child, "hello").expect("create child");

  if background_scan {
    analyzer.scan(std::time::UNIX_EPOCH);
  } else {
    analyzer.on_scanned_change(&child);
  }
  assert!(
    next_events(&mut analyzer)
      .await
      .contains(&(context.clone(), FsEventKind::Change))
  );
  analyzer
    .update(empty(), empty(), empty())
    .await
    .expect("empty update");
  assert_patterns(&analyzer, vec![(context, RecursiveMode::NonRecursive)]);
}

#[tokio::test]
async fn test_context_scan_refreshes_the_parent_context() {
  assert_scan_appearance_refreshes_context(false).await;
}

#[tokio::test]
async fn test_background_scan_refreshes_the_context() {
  assert_scan_appearance_refreshes_context(true).await;
}

#[tokio::test]
async fn test_scanner_remembers_a_removal_until_the_file_is_unregistered() {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let gone = InternedPath::from(base.join("gone.js"));
  let present = InternedPath::from(base.join("present.js"));
  fs::write(&present, "").expect("create present file");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(added(&gone), empty(), empty())
    .await
    .expect("register absent file");
  analyzer.scan(std::time::SystemTime::UNIX_EPOCH);
  assert_eq!(
    next_events(&mut analyzer).await,
    vec![(gone.clone(), FsEventKind::Remove)]
  );

  analyzer
    .update(
      (vec![gone.clone(), present.clone()], vec![]),
      empty(),
      empty(),
    )
    .await
    .expect("rewatch both files");
  // The file scan sends removals before changes. A duplicate removal would
  // arrive before this present file's change.
  analyzer.scan(std::time::SystemTime::UNIX_EPOCH);
  assert_eq!(
    next_events(&mut analyzer).await,
    vec![(present, FsEventKind::Change)]
  );

  analyzer
    .update(removed(&gone), empty(), empty())
    .await
    .expect("unregister absent file");
  analyzer
    .update(added(&gone), empty(), empty())
    .await
    .expect("register absent file again");
  analyzer.scan(std::time::SystemTime::UNIX_EPOCH);
  assert_eq!(
    next_events(&mut analyzer).await,
    vec![(gone, FsEventKind::Remove)]
  );
}

#[tokio::test]
async fn test_rescan_invalidates_before_empty_paths_and_unsupported_kind_returns() {
  for include_path in [false, true] {
    let temp = TempDir::new().expect("create fixture");
    let base = temp
      .path()
      .canonicalize()
      .expect("resolve fixture")
      .assert_utf8();
    let context = InternedPath::from(base.join("ctx"));
    fs::create_dir(&context).expect("create context");
    let analyzer = DirectoryAnalyzer::default();
    analyzer
      .update(empty(), added(&context), empty())
      .await
      .expect("register context");
    assert_patterns(
      &analyzer,
      vec![(context.clone(), RecursiveMode::NonRecursive)],
    );
    fs::remove_dir(&context).expect("remove context without a native removal event");

    let mut event = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    if include_path {
      event = event.add_path(context.as_std_path().to_path_buf());
    }
    analyzer.on_native_event(event);
    analyzer
      .update(empty(), empty(), empty())
      .await
      .expect("empty update");
    assert_patterns(
      &analyzer,
      vec![(InternedPath::from(base), RecursiveMode::NonRecursive)],
    );
  }
}

#[cfg(unix)]
mod symlinks {
  use rspack_paths::Utf8PathBuf as PathBuf;

  use super::*;

  fn external_link() -> (TempDir, PathBuf, PathBuf) {
    let temp = TempDir::new().expect("create fixture");
    let base = temp
      .path()
      .canonicalize()
      .expect("resolve fixture")
      .assert_utf8();
    let project = base.join("project");
    let target = base.join("external");
    fs::create_dir(&project).expect("create project");
    std::os::unix::fs::symlink(&target, project.join("link")).expect("create external symlink");
    (temp, project, target)
  }

  #[tokio::test]
  async fn test_resolved_directory_symlink_retarget_refreshes_a_missing_dependency() {
    for has_subdirectory in [true, false] {
      let (_temp, project, target) = external_link();
      fs::create_dir(&target).expect("create initial target");
      if has_subdirectory {
        fs::create_dir(target.join("sub")).expect("create initial subdirectory");
      }
      let replacement = target.with_file_name("replacement");
      fs::create_dir(&replacement).expect("create replacement target");
      if !has_subdirectory {
        fs::create_dir(replacement.join("sub")).expect("create replacement subdirectory");
      }
      let missing = InternedPath::from(project.join("link/sub/a.js"));
      let analyzer = DirectoryAnalyzer::default();
      analyzer
        .update(empty(), empty(), added(&missing))
        .await
        .expect("register missing dependency");
      let initial_expected = if has_subdirectory {
        vec![(
          InternedPath::from(project.join("link/sub")),
          RecursiveMode::NonRecursive,
        )]
      } else {
        vec![
          (
            InternedPath::from(project.clone()),
            RecursiveMode::NonRecursive,
          ),
          (
            InternedPath::from(project.join("link")),
            RecursiveMode::NonRecursive,
          ),
        ]
      };
      assert_patterns(&analyzer, initial_expected);

      fs::remove_file(project.join("link")).expect("remove initial link");
      std::os::unix::fs::symlink(&replacement, project.join("link")).expect("retarget link");
      analyzer
        .update(empty(), empty(), empty())
        .await
        .expect("empty update after retargeting");
      let retarget_expected = if has_subdirectory {
        vec![
          (
            InternedPath::from(project.clone()),
            RecursiveMode::NonRecursive,
          ),
          (
            InternedPath::from(project.join("link")),
            RecursiveMode::NonRecursive,
          ),
        ]
      } else {
        vec![(
          InternedPath::from(project.join("link/sub")),
          RecursiveMode::NonRecursive,
        )]
      };
      assert_patterns(&analyzer, retarget_expected);
    }
  }

  #[tokio::test]
  async fn test_resolved_directory_symlink_unlink_refreshes_a_missing_dependency() {
    for has_subdirectory in [true, false] {
      let (_temp, project, target) = external_link();
      fs::create_dir(&target).expect("create target directory");
      if has_subdirectory {
        fs::create_dir(target.join("sub")).expect("create target subdirectory");
      }
      let missing = InternedPath::from(project.join("link/sub/a.js"));
      let analyzer = DirectoryAnalyzer::default();
      analyzer
        .update(empty(), empty(), added(&missing))
        .await
        .expect("register missing dependency");
      let unlink_before_expected = if has_subdirectory {
        vec![(
          InternedPath::from(project.join("link/sub")),
          RecursiveMode::NonRecursive,
        )]
      } else {
        vec![
          (
            InternedPath::from(project.clone()),
            RecursiveMode::NonRecursive,
          ),
          (
            InternedPath::from(project.join("link")),
            RecursiveMode::NonRecursive,
          ),
        ]
      };
      assert_patterns(&analyzer, unlink_before_expected);

      fs::remove_file(project.join("link")).expect("unlink resolved directory symlink");
      analyzer
        .update(empty(), empty(), empty())
        .await
        .expect("empty update after unlinking");
      assert_patterns(
        &analyzer,
        vec![(
          InternedPath::from(project.clone()),
          RecursiveMode::NonRecursive,
        )],
      );
    }
  }

  #[tokio::test]
  async fn test_dangling_symlink_recovery_refreshes_an_unchanged_missing_dependency() {
    let (_temp, project, target) = external_link();
    let missing = InternedPath::from(project.join("link/a.js"));
    let analyzer = DirectoryAnalyzer::default();
    analyzer
      .update(empty(), empty(), added(&missing))
      .await
      .expect("register missing dependency");
    assert_patterns(
      &analyzer,
      vec![(
        InternedPath::from(project.clone()),
        RecursiveMode::NonRecursive,
      )],
    );

    fs::create_dir(&target).expect("create external target");
    assert!(!missing.exists());
    analyzer
      .update(empty(), empty(), empty())
      .await
      .expect("unchanged missing subscription");
    assert_patterns(
      &analyzer,
      vec![
        (
          InternedPath::from(project.clone()),
          RecursiveMode::NonRecursive,
        ),
        (
          InternedPath::from(project.join("link")),
          RecursiveMode::NonRecursive,
        ),
      ],
    );
  }

  #[tokio::test]
  async fn test_file_target_becoming_a_directory_refreshes_a_descendant_dependency() {
    let (_temp, project, target) = external_link();
    fs::write(&target, "regular file").expect("create external file target");
    let missing = InternedPath::from(project.join("link/a.js"));
    let analyzer = DirectoryAnalyzer::default();
    analyzer
      .update(empty(), empty(), added(&missing))
      .await
      .expect("register missing dependency");
    assert_patterns(
      &analyzer,
      vec![(
        InternedPath::from(project.clone()),
        RecursiveMode::NonRecursive,
      )],
    );

    fs::remove_file(&target).expect("remove external file");
    fs::create_dir(&target).expect("replace external file with directory");
    analyzer
      .update(empty(), empty(), empty())
      .await
      .expect("empty update");
    assert_patterns(
      &analyzer,
      vec![
        (
          InternedPath::from(project.clone()),
          RecursiveMode::NonRecursive,
        ),
        (
          InternedPath::from(project.join("link")),
          RecursiveMode::NonRecursive,
        ),
      ],
    );
  }

  #[tokio::test]
  async fn test_file_target_becoming_a_directory_refreshes_context_and_missing_roots() {
    for is_context in [false, true] {
      let (_temp, project, target) = external_link();
      fs::write(&target, "regular file").expect("create external file target");
      let link = InternedPath::from(project.join("link"));
      let analyzer = DirectoryAnalyzer::default();
      if is_context {
        analyzer
          .update(empty(), added(&link), empty())
          .await
          .expect("register context symlink");
      } else {
        analyzer
          .update(empty(), empty(), added(&link))
          .await
          .expect("register missing symlink");
      }
      assert_patterns(
        &analyzer,
        vec![(
          InternedPath::from(project.clone()),
          RecursiveMode::NonRecursive,
        )],
      );

      fs::remove_file(&target).expect("remove external file");
      fs::create_dir(&target).expect("replace external file with directory");
      analyzer
        .update(empty(), empty(), empty())
        .await
        .expect("empty update");
      let expected = if is_context {
        vec![
          (InternedPath::from(project), RecursiveMode::NonRecursive),
          (link, RecursiveMode::NonRecursive),
        ]
      } else {
        vec![(InternedPath::from(project), RecursiveMode::NonRecursive)]
      };
      assert_patterns(&analyzer, expected);
    }
  }
}

#[tokio::test]
async fn nested_contexts_route_unscanned_children_after_either_unsubscribes() {
  let temp = TempDir::new().expect("create fixture");
  let outer = InternedPath::from(
    temp
      .path()
      .canonicalize()
      .expect("resolve fixture")
      .assert_utf8(),
  );
  let inner = InternedPath::from(outer.join("inner"));
  fs::create_dir(&inner).expect("create nested context");
  let event = Event::new(EventKind::Remove(notify::event::RemoveKind::File))
    .add_path(inner.join("unscanned/child.js").into_std_path_buf());

  for (unregistered, remaining) in [(&inner, &outer), (&outer, &inner)] {
    let mut analyzer = DirectoryAnalyzer::default();
    analyzer
      .update(empty(), added(&outer), empty())
      .await
      .expect("register outer context");
    analyzer.on_scanned_change(&inner);
    assert_eq!(
      next_events(&mut analyzer).await,
      vec![(outer.clone(), FsEventKind::Change)]
    );
    analyzer
      .update(empty(), added(&inner), added(&inner))
      .await
      .expect("also register inner as a context and missing dependency");

    analyzer.on_native_event(event.clone());
    assert_eq!(
      next_events(&mut analyzer).await,
      vec![
        (inner.clone(), FsEventKind::Change),
        (outer.clone(), FsEventKind::Change)
      ]
    );
    analyzer
      .update(empty(), removed(unregistered), removed(&inner))
      .await
      .expect("unregister one context and the overlapping missing dependency");
    analyzer.on_native_event(event.clone());
    assert_eq!(
      next_events(&mut analyzer).await,
      vec![(remaining.clone(), FsEventKind::Change)]
    );
  }
}

async fn assert_context_removal(
  analyzer: &mut DirectoryAnalyzer,
  path: &InternedPath,
  kind: notify::event::RemoveKind,
  changed_contexts: &[&InternedPath],
  removed_dependency: bool,
) {
  analyzer.on_native_event(
    Event::new(EventKind::Remove(kind)).add_path(path.as_std_path().to_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("the watcher should report the removal");
  assert_eq!(batch.context_removal.as_ref(), Some(path));
  let expected_raw: Vec<_> = removed_dependency
    .then(|| (path.clone(), FsEventKind::Remove))
    .into_iter()
    .collect();
  assert_eq!(batch.raw, expected_raw);

  let mut expected_dependencies = expected_raw;
  expected_dependencies.extend(
    changed_contexts
      .iter()
      .map(|&dir| (dir.clone(), FsEventKind::Change)),
  );
  let mut dependencies = batch.dependencies;
  dependencies.sort_by(|a, b| a.0.cmp(&b.0));
  dependencies.dedup();
  expected_dependencies.sort_by(|a, b| a.0.cmp(&b.0));
  assert_eq!(dependencies, expected_dependencies);
}

#[tokio::test]
async fn removing_nested_context_members_reports_each_path_and_its_affected_dependencies() {
  use notify::event::RemoveKind;

  let temp = TempDir::new().expect("create fixture");
  let parent = InternedPath::from(
    temp
      .path()
      .canonicalize()
      .expect("resolve fixture")
      .assert_utf8(),
  );
  let child = InternedPath::from(parent.join("child"));
  let inside = InternedPath::from(child.join("inside.js"));
  for (files, missing) in [
    (empty(), empty()),
    (added(&inside), empty()),
    (empty(), added(&inside)),
    (added(&child), empty()),
    (empty(), added(&child)),
  ] {
    let is_dependency = |path| files.0.contains(path) || missing.0.contains(path);
    let inside_dependency = is_dependency(&inside);
    let child_dependency = is_dependency(&child);
    fs::create_dir(&child).expect("create nested context");
    fs::write(&inside, "").expect("populate nested context");

    let mut analyzer = DirectoryAnalyzer::default();
    analyzer
      .update(
        files,
        (vec![parent.clone(), child.clone()], vec![]),
        missing,
      )
      .await
      .expect("subscribe to nested contexts");

    fs::remove_file(&inside).expect("remove nested file");
    assert_context_removal(
      &mut analyzer,
      &inside,
      RemoveKind::File,
      &[&parent, &child],
      inside_dependency,
    )
    .await;

    fs::remove_dir(&child).expect("remove empty context");
    assert_context_removal(
      &mut analyzer,
      &child,
      RemoveKind::Folder,
      &[&parent],
      child_dependency,
    )
    .await;
  }
}

#[tokio::test]
async fn an_event_on_a_known_directory_does_not_rescan_it() {
  use std::sync::{Arc, Mutex};

  use notify::event::ModifyKind;
  use rspack_watcher::FsWatcherIgnored;

  let temp = TempDir::new().expect("create fixture");
  let ctx = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let sub = ctx.join("sub");
  let inner = sub.join("inner");
  fs::create_dir(&sub).expect("create subdirectory");
  fs::write(&inner, "before").expect("write member");

  let queried = Arc::new(Mutex::new(Vec::new()));
  let log = Arc::clone(&queried);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    log.lock().expect("record query").push(path);
    Box::pin(async { false })
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  let context = InternedPath::from(ctx);
  analyzer
    .register_and_scan_context(context.clone(), std::time::SystemTime::now())
    .await
    .expect("initial scan");
  let visited_inner = || {
    queried
      .lock()
      .expect("read queries")
      .iter()
      .any(|path| rspack_paths::Utf8Path::new(path) == inner)
  };
  assert!(visited_inner(), "initial scan must visit the member");
  queried.lock().expect("reset queries").clear();

  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Any)).add_path(sub.into_std_path_buf()),
  );
  assert!(
    next_events(&mut analyzer)
      .await
      .contains(&(context, FsEventKind::Change))
  );
  assert!(!visited_inner(), "the known directory was scanned again");
}
