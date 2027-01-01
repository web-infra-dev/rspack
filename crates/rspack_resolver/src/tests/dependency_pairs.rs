#![cfg(unix)]

use std::{fs, io, os::unix::fs::symlink};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};

use crate::{Resolver, context::ResolveContext as Ctx};

fn assert_pair(deps: &[InternedPath], logical: &Utf8Path, target: &Utf8Path) {
  assert_eq!(deps.len(), 2, "{deps:?}");
  assert!(deps.contains(&logical.into()));
  assert!(deps.contains(&target.into()));
}

#[tokio::test]
async fn repeated_probes_record_each_link_pair_once() -> io::Result<()> {
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  let target = root.join("lib");
  let link = root.join("alias");
  fs::create_dir(&target)?;
  fs::write(target.join("entry.js"), "")?;
  symlink(&target, &link)?;
  let resolver = Resolver::default();
  let cache = &resolver.inner.cache;
  for name in ["entry.js", "missing.js"] {
    let path = cache.value(&link.join(name));
    let mut ctx = Ctx::tracking_dependencies(true);
    for _ in 0..3 {
      assert_eq!(
        path.is_file(cache.fs.as_ref(), &mut ctx).await,
        name == "entry.js"
      );
    }
    let deps = if name == "entry.js" {
      ctx.file_dependencies.as_deref()
    } else {
      ctx.missing_dependencies.as_deref()
    };
    assert_pair(deps.unwrap(), path.path(), &target.join(name));
  }
  Ok(())
}

#[tokio::test]
async fn cached_manifest_replays_each_link_pair_once() -> io::Result<()> {
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  let resolver = Resolver::default();
  for name in ["present", "missing"] {
    let target = root.join(name);
    let link = root.join(format!("{name}-link"));
    fs::create_dir(&target)?;
    symlink(&target, &link)?;
    if name == "present" {
      fs::write(target.join("package.json"), "{}")?;
    }
    let directory = resolver.inner.cache.value(&link);
    let mut ctx = Ctx::tracking_dependencies(true);
    for _ in 0..3 {
      let package = directory
        .package_json(&resolver.inner, &mut ctx)
        .await
        .expect("read manifest");
      assert_eq!(package.is_some(), name == "present");
    }
    let deps = if name == "present" {
      ctx.file_dependencies.as_deref()
    } else {
      ctx.missing_dependencies.as_deref()
    };
    assert_pair(
      deps.unwrap(),
      &link.join("package.json"),
      &target.join("package.json"),
    );
  }
  Ok(())
}

#[tokio::test]
async fn different_links_to_one_target_keep_both_logical_dependencies() -> io::Result<()> {
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  let target = root.join("entry.js");
  fs::write(&target, "")?;
  let resolver = Resolver::default();
  let cache = &resolver.inner.cache;
  let mut ctx = Ctx::tracking_dependencies(true);
  for name in ["first", "second"] {
    let link = root.join(name);
    symlink(&target, &link)?;
    let path = cache.value(&link);
    assert!(path.is_file(cache.fs.as_ref(), &mut ctx).await);
  }
  let mut resolved = crate::ResolveContext::default();
  ctx.collect_dependencies(&mut resolved);
  for name in ["first", "second", "entry.js"] {
    assert!(resolved.file_dependencies.contains(&root.join(name).into()));
  }
  Ok(())
}
