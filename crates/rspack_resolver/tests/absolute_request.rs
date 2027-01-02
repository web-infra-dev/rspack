#![cfg(unix)]

use std::{fs, io, os::unix::fs::symlink};

use rspack_paths::AssertUtf8;
use rspack_resolver::{ResolveContext, ResolveOptions, Resolver};

#[tokio::test]
async fn normalize_absolute_requests_before_following_symlinks() -> io::Result<()> {
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  let app = root.join("app");
  let lib = root.join("packages/lib");
  fs::create_dir(&app)?;
  fs::create_dir_all(&lib)?;
  symlink("../packages/lib", app.join("link"))?;
  fs::write(app.join("file.js"), "app")?;
  fs::write(root.join("packages/file.js"), "packages")?;
  fs::write(lib.join("index.js"), "")?;

  for symlinks in [true, false] {
    let resolver = Resolver::new(ResolveOptions {
      symlinks,
      ..Default::default()
    });
    let expected = app.join("file.js");
    for request in ["link/../file.js", "absent/../file.js", ".//file.js"] {
      let absolute = app.join(request);
      let mut ctx = ResolveContext::default();
      let result = resolver
        .resolve_with_context(&app, absolute.as_str(), &mut ctx)
        .await
        .expect("resolve the normalized request");
      assert_eq!(result.path().as_str(), expected.as_str());
      assert!(ctx.file_dependencies.contains(&(&expected).into()));
      assert!(
        !ctx
          .file_dependencies
          .iter()
          .any(|p| p.as_path().as_str() == absolute.as_str())
      );
    }

    let linked = app.join("link/index.js");
    let result = resolver
      .resolve(&app, linked.as_str())
      .await
      .expect("resolve through link");
    assert_eq!(
      result.path(),
      if symlinks {
        lib.join("index.js")
      } else {
        linked
      }
    );
  }
  Ok(())
}
