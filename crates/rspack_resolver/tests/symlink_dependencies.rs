#![cfg(unix)]

use std::{fs, io, os::unix::fs::symlink};

use rspack_paths::AssertUtf8;
use rspack_resolver::{ResolveContext, ResolveError, ResolveOptions, Resolver, Utf8PathBuf};

fn workspace() -> io::Result<(tempfile::TempDir, Utf8PathBuf)> {
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  fs::create_dir_all(root.join("app/node_modules"))?;
  fs::create_dir_all(root.join("packages/lib/src"))?;
  fs::write(
    root.join("packages/lib/package.json"),
    r#"{"main":"./src/index"}"#,
  )?;
  fs::write(root.join("packages/lib/src/index.js"), "")?;
  symlink("../../packages/lib", root.join("app/node_modules/lib"))?;
  Ok((tmp, root))
}

#[tokio::test]
async fn workspace_dependencies_follow_the_resolvers_symlink_option() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let app = root.join("app");
  let link = app.join("node_modules/lib");
  let target = root.join("packages/lib");
  let resolver = Resolver::new(ResolveOptions {
    extensions: vec![".ts".into(), ".js".into()],
    ..Default::default()
  });
  let logical = resolver.clone_with_options(ResolveOptions {
    symlinks: false,
    ..resolver.options().clone()
  });

  for resolver in [&resolver, &logical, &resolver, &logical] {
    let follow = resolver.options().symlinks;
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(&app, "lib", &mut ctx)
      .await
      .expect("resolve lib");
    let expected = if follow { &target } else { &link };
    assert_eq!(result.path(), expected.join("src/index.js"));
    for path in ["package.json", "src/index.js"] {
      assert!(ctx.file_dependencies.contains(&link.join(path).into()));
      assert_eq!(
        ctx.file_dependencies.contains(&target.join(path).into()),
        follow,
        "{path}"
      );
    }
    for path in ["src/index.ts", "src/package.json"] {
      assert!(ctx.missing_dependencies.contains(&link.join(path).into()));
      assert_eq!(
        ctx.missing_dependencies.contains(&target.join(path).into()),
        follow,
        "{path}"
      );
    }
  }
  fs::write(target.join("src/index.ts"), "")?;
  resolver.clear_cache();
  let mut ctx = ResolveContext::default();
  let result = resolver
    .resolve_with_context(&app, "lib", &mut ctx)
    .await
    .expect("resolve new entry");
  assert_eq!(result.path(), target.join("src/index.ts"));
  assert!(
    ctx
      .file_dependencies
      .contains(&target.join("src/index.ts").into())
  );
  assert!(
    !ctx
      .missing_dependencies
      .contains(&target.join("src/index.ts").into())
  );
  Ok(())
}

#[tokio::test]
async fn failed_resolution_tracks_missing_suffix_through_nested_links() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  symlink("lib", root.join("app/node_modules/alias"))?;
  fs::create_dir(root.join("shared"))?;
  symlink("../../shared", root.join("packages/lib/generated"))?;
  let resolver = Resolver::default();
  let request = "alias/generated/deep/missing";
  for _ in 0..2 {
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(root.join("app"), request, &mut ctx)
      .await;
    assert!(matches!(result, Err(ResolveError::NotFound(_))));
    for path in [
      "app/node_modules/alias/generated/deep/missing.js",
      "shared/deep/missing.js",
    ] {
      assert!(
        ctx.missing_dependencies.contains(&root.join(path).into()),
        "{path}"
      );
      assert!(!ctx.file_dependencies.contains(&root.join(path).into()));
    }
  }
  Ok(())
}

#[tokio::test]
async fn linked_package_json_is_a_file_dependency_even_on_parse_error() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  fs::write(root.join("invalid.json"), "{")?;
  symlink("../invalid.json", root.join("app/package.json"))?;
  let mut ctx = ResolveContext::default();
  let result = Resolver::default()
    .resolve_with_context(root.join("app"), "lib", &mut ctx)
    .await;
  assert!(matches!(result, Err(ResolveError::JSON(_))));
  assert!(
    ctx
      .file_dependencies
      .contains(&root.join("app/package.json").into())
  );
  assert!(
    ctx
      .file_dependencies
      .contains(&root.join("invalid.json").into())
  );
  Ok(())
}

#[tokio::test]
async fn file_and_directory_dependencies_under_a_symlink() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let link = root.join("app/node_modules/lib");
  let target = root.join("packages/lib");
  fs::write(root.join("manifest.json"), "{}")?;
  symlink("../../../manifest.json", target.join("src/package.json"))?;

  let resolver = Resolver::default();
  for _ in 0..2 {
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(root.join("app"), "lib/src", &mut ctx)
      .await
      .expect("resolve the directory entry");
    assert_eq!(result.path(), target.join("src/index.js"));
    for path in [
      link.join("src"),
      target.join("src"),
      link.join("src/index.js"),
      target.join("src/index.js"),
      link.join("src/package.json"),
      root.join("manifest.json"),
    ] {
      let path = rspack_resolver::InternedPath::from(path);
      assert!(ctx.file_dependencies.contains(&path), "{path}");
    }
    assert!(
      !ctx
        .file_dependencies
        .contains(&target.join("src/package.json").into())
    );
  }
  Ok(())
}

#[tokio::test]
async fn missing_node_modules_under_linked_context_survives_cache_hits() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let link = root.join("app/node_modules/lib/src");
  let target = root.join("packages/lib/src");
  let resolver = Resolver::default();
  for _ in 0..2 {
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(&link, "absent-package", &mut ctx)
      .await;
    assert!(matches!(result, Err(ResolveError::NotFound(_))));
    for parent in [&link, &target] {
      assert!(
        ctx
          .missing_dependencies
          .contains(&parent.join("node_modules").into())
      );
    }
  }
  Ok(())
}

#[tokio::test]
async fn failed_directory_probe_keeps_link_targets_when_a_sibling_file_wins() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let target = root.join("packages/lib");
  fs::write(target.join("package.json"), r#"{"main":"./src/missing"}"#)?;
  let fallback = root.join("app/node_modules/lib.js");
  fs::write(&fallback, "")?;
  let resolver = Resolver::default();
  for _ in 0..2 {
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(root.join("app"), "lib", &mut ctx)
      .await
      .expect("resolve the sibling file");
    assert_eq!(result.path(), fallback);
    assert!(
      ctx
        .file_dependencies
        .contains(&target.join("package.json").into())
    );
    assert!(
      ctx
        .missing_dependencies
        .contains(&target.join("src/missing.js").into())
    );
  }
  Ok(())
}

#[tokio::test]
async fn realpath_preserves_normalization_across_cache_hits() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  // Use native path traversal so PnP does not collapse `src-link/..` before the probe.
  let fs = rspack_resolver::FileSystemOs::new(rspack_resolver::FileSystemOptions {
    #[cfg(feature = "yarn_pnp")]
    enable_pnp: false,
  });
  let resolver = Resolver::new_with_file_system(fs, ResolveOptions::default());
  let target = root.join("packages/lib/src/index.js");
  symlink(
    "../../packages/lib/src",
    root.join("app/node_modules/src-link"),
  )?;
  for request in [
    "packages/lib/src/index.js",
    "packages/lib//src/./index.js",
    "app/node_modules/lib/src/../src/index.js",
    "app/node_modules/src-link/../src/index.js",
  ] {
    let request = root.join(request);
    for _ in 0..2 {
      let mut ctx = ResolveContext::default();
      let result = resolver
        .resolve_with_context(&root, request.as_str(), &mut ctx)
        .await
        .expect("resolve the normalized workspace entry");
      assert_eq!(result.path().as_str(), target.as_str(), "{request}");
      assert!(
        ctx
          .file_dependencies
          .contains(&rspack_resolver::InternedPath::from(&target))
      );
    }
  }
  Ok(())
}

#[tokio::test]
async fn missing_targets_follow_a_relinked_workspace_after_cache_clear() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let resolver = Resolver::default();
  let app = root.join("app");
  let link = app.join("node_modules/lib");
  let first = root.join("packages/lib");
  let second = root.join("packages/other");
  fs::create_dir_all(second.join("src"))?;
  fs::write(second.join("package.json"), r#"{"main":"./src/index"}"#)?;
  fs::write(second.join("src/index.js"), "")?;
  for target in [&first, &second] {
    if target == &second {
      fs::remove_file(&link)?;
      symlink("../../packages/other", &link)?;
      resolver.clear_cache();
    }
    for _ in 0..2 {
      let mut ctx = ResolveContext::default();
      let result = resolver
        .resolve_with_context(&app, "lib", &mut ctx)
        .await
        .expect("resolve workspace");
      assert_eq!(result.path(), target.join("src/index.js"));
      for suffix in ["src/index", "src/package.json"] {
        assert!(ctx.missing_dependencies.contains(&link.join(suffix).into()));
        assert!(
          ctx
            .missing_dependencies
            .contains(&target.join(suffix).into())
        );
        if target == &second {
          assert!(
            !ctx
              .missing_dependencies
              .contains(&first.join(suffix).into())
          );
        }
      }
    }
  }
  Ok(())
}

#[tokio::test]
async fn missing_link_under_a_linked_directory_keeps_its_location() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let resolver = Resolver::default();
  let real = root.join("packages/lib/src/absent.js");
  symlink("not-created.js", &real)?;
  for _ in 0..2 {
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(root.join("app"), "lib/src/absent.js", &mut ctx)
      .await;
    assert!(matches!(result, Err(ResolveError::NotFound(_))));
    assert!(
      ctx
        .missing_dependencies
        .contains(&rspack_resolver::InternedPath::from(&real))
    );
    assert!(
      ctx
        .missing_dependencies
        .contains(&root.join("app/node_modules/lib/src/absent.js").into())
    );
  }
  Ok(())
}

#[tokio::test]
async fn missing_parent_component_does_not_mark_the_package_as_missing() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let fs = rspack_resolver::FileSystemOs::new(rspack_resolver::FileSystemOptions {
    #[cfg(feature = "yarn_pnp")]
    enable_pnp: false,
  });
  let resolver = Resolver::new_with_file_system(
    fs,
    ResolveOptions {
      alias_fields: vec![vec!["browser".into()]],
      ..Default::default()
    },
  );
  let specifier = root.join("app/node_modules/lib/absent/../nope.js");
  for _ in 0..2 {
    let mut ctx = ResolveContext::default();
    let result = resolver
      .resolve_with_context(&root, specifier.as_str(), &mut ctx)
      .await;
    assert!(matches!(result, Err(ResolveError::NotFound(_))));
    assert!(
      ctx
        .missing_dependencies
        .contains(&root.join("packages/lib/absent").into())
    );
    assert!(
      !ctx
        .missing_dependencies
        .contains(&root.join("packages/lib").into()),
      "{ctx:?}"
    );
  }
  Ok(())
}

#[tokio::test]
async fn missing_package_map_replays_link_target_until_created() -> io::Result<()> {
  let (_tmp, root) = workspace()?;
  let logical = root.join("app/node_modules/lib/map.json");
  let target = root.join("packages/lib/map.json");
  let resolver = Resolver::new(ResolveOptions {
    package_map: Some(logical.clone()),
    ..Default::default()
  });
  for present in [false, true] {
    if present {
      fs::write(&target, "{")?;
      resolver.clear_cache();
    }
    for _ in 0..2 {
      let mut ctx = ResolveContext::default();
      let result = resolver
        .resolve_with_context(root.join("app"), "lib", &mut ctx)
        .await;
      assert!(matches!(
        result,
        Err(ResolveError::PackageMapInvalid { .. })
      ));
      for path in [&logical, &target] {
        let dep = rspack_resolver::InternedPath::from(path);
        assert_eq!(ctx.missing_dependencies.contains(&dep), !present);
        assert_eq!(ctx.file_dependencies.contains(&dep), present);
      }
    }
  }
  Ok(())
}
