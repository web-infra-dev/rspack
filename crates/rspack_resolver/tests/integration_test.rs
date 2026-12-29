//! Test public APIs

use std::env;

use rspack_paths::AssertUtf8;
use rspack_resolver::{
  EnforceExtension, ModuleType, Resolution, ResolveContext, ResolveOptions, Resolver,
  Utf8PathBuf as PathBuf,
};

fn dir() -> PathBuf {
  env::current_dir()
    .expect("current dir should be accessible")
    .assert_utf8()
}

async fn resolve(specifier: &str) -> Resolution {
  let path = dir();
  Resolver::new(ResolveOptions::default())
    .resolve(path, specifier)
    .await
    .expect("specifier should resolve")
}

#[tokio::test]
async fn escaped_hash_in_path_and_query() {
  let resolution = resolve("./fixtures/enhanced_resolve/test/fixtures/\0#/a.js?q\0#x#f").await;
  assert_eq!(
    resolution.path(),
    dir().join("fixtures/enhanced_resolve/test/fixtures/#/a.js")
  );
  assert_eq!(resolution.query(), Some("?q\0#x"));
  assert_eq!(resolution.fragment(), Some("#f"));
}

#[tokio::test]
async fn clone() {
  let resolution = resolve("./tests/package.json").await;
  assert_eq!(resolution.clone(), resolution);
}

#[tokio::test]
async fn debug() {
  let resolution = resolve("./tests/package.json").await;
  let s = format!("{resolution:?}");
  assert!(!s.is_empty());
}

#[tokio::test]
async fn eq() {
  let resolution = resolve("./tests/package.json").await;
  assert_eq!(resolution, resolution);
}

#[tokio::test]
async fn package_json() {
  let resolution = resolve("./tests/package.json").await;
  let package_json = resolution.package_json().unwrap();
  assert_eq!(package_json.name.as_ref().unwrap(), "name");
  assert_eq!(package_json.r#type, Some(ModuleType::Module));
  assert!(package_json.side_effects.is_some());
}

#[cfg(feature = "package_json_raw_json_api")]
#[tokio::test]
async fn package_json_raw_json_api() {
  let resolution = resolve("./tests/package.json").await;
  assert!(
    resolution
      .package_json()
      .unwrap()
      .raw_json()
      .get("name")
      .is_some_and(|name| name == "name")
  );
}

#[tokio::test]
async fn clear_cache() {
  let resolver = Resolver::new(ResolveOptions::default());
  resolver.clear_cache(); // exists
}

#[tokio::test]
async fn options() {
  let resolver = Resolver::new(ResolveOptions::default());
  let options = resolver.options();
  assert!(!format!("{options:?}").is_empty());
}

#[tokio::test]
async fn debug_resolver() {
  let resolver = Resolver::new(ResolveOptions::default());
  assert!(!format!("{resolver:?}").is_empty());
}

#[tokio::test]
async fn dependencies() {
  let path = dir();
  let mut ctx = ResolveContext::default();
  let _ = Resolver::new(ResolveOptions::default())
    .resolve_with_context(path, "./tests/package.json", &mut ctx)
    .await;
  assert!(!ctx.file_dependencies.is_empty());
  assert!(ctx.missing_dependencies.is_empty());
}

#[tokio::test]
async fn options_api() {
  _ = ResolveOptions::default()
    .with_builtin_modules(true)
    .with_condition_names(&[])
    .with_extension(".js")
    .with_force_extension(EnforceExtension::Auto)
    .with_fully_specified(true)
    .with_main_field("asdf")
    .with_main_file("main")
    .with_module("module")
    .with_prefer_absolute(true)
    .with_prefer_relative(true)
    .with_root(PathBuf::new())
    .with_symbolic_link(true);
}

#[cfg(windows)]
#[tokio::test]
async fn windows_dos_device_paths() {
  let tests_dir = dir().join("tests");
  let contexts = [
    PathBuf::from(format!(r"\\?\{tests_dir}")),
    PathBuf::from(format!(r"\\.\{tests_dir}")),
  ];
  let resolver = Resolver::new(ResolveOptions {
    symlinks: false,
    ..ResolveOptions::default()
  });

  for context in contexts {
    let expected = context.join("package.json");
    let resolution = resolver
      .resolve(&context, "./package.json")
      .await
      .expect("relative request should resolve from a DOS device path");
    assert_eq!(resolution.path(), expected.as_path());

    let request = format!("{expected}?foo=bar#fragment");
    let resolution = resolver
      .resolve(dir(), &request)
      .await
      .expect("absolute DOS device path should resolve");
    assert_eq!(resolution.path(), expected.as_path());
    assert_eq!(resolution.query(), Some("?foo=bar"));
    assert_eq!(resolution.fragment(), Some("#fragment"));
  }
}

#[tokio::test]
async fn resolver_releases_package_json_after_clear_and_drop() {
  use std::sync::Arc;

  let temp = tempfile::tempdir().expect("tempdir should be created");
  let root = temp.path().to_path_buf().assert_utf8();
  let nm_pkg = root.join("node_modules/pkg");
  std::fs::create_dir_all(&nm_pkg).expect("node_modules/pkg dir should be created");
  std::fs::write(root.join("package.json"), r#"{"name":"root"}"#).expect("package.json written");
  std::fs::write(root.join("index.js"), "").expect("index.js written");
  std::fs::write(nm_pkg.join("index.js"), "").expect("pkg/index.js written");

  let resolver = Resolver::new(ResolveOptions::default());

  let res1 = resolver
    .resolve(&root, "./index.js")
    .await
    .expect("index.js should resolve");
  let weak_pkg1 = Arc::downgrade(res1.package_json().expect("package.json exists"));
  drop(res1);
  let pkg_res1 = resolver
    .resolve(&root, "pkg")
    .await
    .expect("pkg should resolve");
  drop(pkg_res1);

  resolver.clear_cache();
  assert!(
    weak_pkg1.upgrade().is_none(),
    "PackageJson should be released after clear_cache()"
  );

  let res2 = resolver
    .resolve(&root, "./index.js")
    .await
    .expect("index.js should resolve after clear_cache");
  let weak_pkg2 = Arc::downgrade(res2.package_json().expect("package.json exists"));
  drop(res2);
  let pkg_res2 = resolver
    .resolve(&root, "pkg")
    .await
    .expect("pkg should resolve after clear_cache");
  drop(pkg_res2);

  drop(resolver);
  assert!(
    weak_pkg2.upgrade().is_none(),
    "PackageJson should be released after drop(resolver)"
  );
}
