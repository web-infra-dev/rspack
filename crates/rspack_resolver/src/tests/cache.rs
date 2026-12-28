use std::sync::Arc;

use rspack_paths::{AssertUtf8, InternedPath, Utf8PathBuf};

use crate::{FileSystemOs, ResolveOptions, Resolver, cache::Cache, context::ResolveContext as Ctx};

fn setup_temp_files(files: &[(&str, &str)]) -> (tempfile::TempDir, Utf8PathBuf) {
  let dir = tempfile::tempdir().expect("tempdir should be created");
  let root = dir.path().to_path_buf().assert_utf8();
  for (rel, content) in files {
    let full = rel
      .split('/')
      .fold(root.clone(), |path, segment| path.join(segment));
    if let Some(parent) = full.parent() {
      std::fs::create_dir_all(parent).expect("parent dirs should be created");
    }
    std::fs::write(&full, content).expect("file should be written");
  }
  (dir, root)
}

#[tokio::test]
async fn cached_node_modules_does_not_leak_after_clear() {
  let (_temp, root) = setup_temp_files(&[("project/node_modules/pkg/index.js", "")]);
  let cache = Cache::new(Box::new(FileSystemOs::default()));

  let dir = cache.value(&root.join("project"));
  let nm = dir
    .cached_node_modules(&cache, &mut Ctx::default())
    .await
    .expect("node_modules exists");

  let weak_dir = dir.downgrade();
  let weak_nm = nm.downgrade();
  drop(dir);
  drop(nm);

  cache.clear();

  assert!(
    weak_dir.upgrade().is_none(),
    "dir CachedPathImpl leaked after cache.clear()"
  );
  assert!(
    weak_nm.upgrade().is_none(),
    "node_modules CachedPathImpl leaked after cache.clear()"
  );
  assert_eq!(weak_dir.strong_count(), 0);
  assert_eq!(weak_dir.weak_count(), 0);
  assert_eq!(weak_nm.strong_count(), 0);
  assert_eq!(weak_nm.weak_count(), 0);
}

#[tokio::test]
async fn resolver_clear_cache_releases_package_json_with_node_modules() {
  let (_temp, root) = setup_temp_files(&[
    ("project/package.json", r#"{"name":"project"}"#),
    ("project/index.js", ""),
    ("project/node_modules/pkg/index.js", ""),
  ]);
  let project = root.join("project");
  let resolver = Resolver::new(ResolveOptions::default());

  let res = resolver
    .resolve(&project, "./index.js")
    .await
    .expect("index.js should resolve");
  let weak_pkg = Arc::downgrade(res.package_json().expect("package.json exists"));
  drop(res);

  let pkg_res = resolver
    .resolve(&project, "pkg")
    .await
    .expect("pkg should resolve through node_modules");
  drop(pkg_res);

  resolver.clear_cache();

  assert!(
    weak_pkg.upgrade().is_none(),
    "PackageJson leaked due to CachedPath Arc cycle after clear_cache()"
  );
}

#[tokio::test]
async fn cached_node_modules_releases_on_drop_without_clear() {
  let (_temp, root) = setup_temp_files(&[("a/b/node_modules/pkg/index.js", "")]);
  let cache = Cache::new(Box::new(FileSystemOs::default()));

  let a_path = root.join("a");
  let a = cache.value(&a_path);
  let dir = cache.value(&a_path.join("b"));
  let nm = dir
    .cached_node_modules(&cache, &mut Ctx::default())
    .await
    .expect("node_modules exists");

  let weak_a = a.downgrade();
  let weak_dir = dir.downgrade();
  let weak_nm = nm.downgrade();
  drop(a);
  drop(dir);
  drop(nm);

  drop(cache);

  assert!(weak_a.upgrade().is_none());
  assert!(weak_dir.upgrade().is_none());
  assert!(weak_nm.upgrade().is_none());
  assert_eq!(weak_a.strong_count(), 0);
  assert_eq!(weak_dir.strong_count(), 0);
  assert_eq!(weak_nm.strong_count(), 0);
  assert_eq!(weak_a.weak_count(), 0);
  assert_eq!(weak_dir.weak_count(), 0);
  assert_eq!(weak_nm.weak_count(), 0);
}

#[tokio::test]
async fn nested_node_modules_chain_releases_all_nodes() {
  let (_temp, root) = setup_temp_files(&[("a/b/node_modules/pkg/node_modules/sub/index.js", "")]);
  let cache = Cache::new(Box::new(FileSystemOs::default()));

  let a_path = root.join("a");
  let b_path = a_path.join("b");
  let a = cache.value(&a_path);
  let b = cache.value(&b_path);
  let nm1 = b
    .cached_node_modules(&cache, &mut Ctx::default())
    .await
    .expect("outer node_modules exists");
  let pkg = cache.value(&b_path.join("node_modules").join("pkg"));
  let nm2 = pkg
    .cached_node_modules(&cache, &mut Ctx::default())
    .await
    .expect("inner node_modules exists");

  let weaks = [
    a.downgrade(),
    b.downgrade(),
    nm1.downgrade(),
    pkg.downgrade(),
    nm2.downgrade(),
  ];
  drop((a, b, nm1, pkg, nm2));

  cache.clear();

  for weak in &weaks {
    assert!(weak.upgrade().is_none());
    assert_eq!(weak.strong_count(), 0);
    assert_eq!(weak.weak_count(), 0);
  }
}

#[tokio::test]
async fn cached_node_modules_recovers_after_cache_clear_while_path_held() {
  let (_temp, root) = setup_temp_files(&[("project/node_modules/pkg/index.js", "")]);
  let cache = Cache::new(Box::new(FileSystemOs::default()));

  let project = root.join("project");
  let dir = cache.value(&project);
  let nm1 = dir
    .cached_node_modules(&cache, &mut Ctx::default())
    .await
    .expect("node_modules exists before clear");
  let weak_nm1 = nm1.downgrade();
  drop(nm1);

  cache.clear();
  assert!(weak_nm1.upgrade().is_none());

  let nm2 = dir
    .cached_node_modules(&cache, &mut Ctx::default())
    .await
    .expect("node_modules should still resolve after cache.clear()");
  assert_eq!(nm2.path(), project.join("node_modules"));
}

#[tokio::test]
async fn cached_node_modules_missing_replays_missing_dependency() {
  let (_temp, root) = setup_temp_files(&[("project/index.js", "")]);
  let cache = Cache::new(Box::new(FileSystemOs::default()));

  let project = root.join("project");
  let dir = cache.value(&project);
  let expected = InternedPath::from(project.join("node_modules"));

  let mut cold_ctx = Ctx::default();
  cold_ctx.init_file_dependencies();
  assert!(
    dir
      .cached_node_modules(&cache, &mut cold_ctx)
      .await
      .is_none()
  );
  assert_eq!(
    cold_ctx.missing_dependencies.as_deref(),
    Some(&[expected.clone()][..])
  );

  let mut warm_ctx = Ctx::default();
  warm_ctx.init_file_dependencies();
  assert!(
    dir
      .cached_node_modules(&cache, &mut warm_ctx)
      .await
      .is_none()
  );
  assert_eq!(
    warm_ctx.missing_dependencies.as_deref(),
    Some(&[expected][..])
  );
}
