use std::process::Command;

use rspack_paths::{AssertUtf8, Utf8Path, Utf8PathExt};
use rspack_resolver::{ResolveOptions, Resolver};

#[derive(serde::Deserialize)]
struct Reference {
  resolutions: Vec<(bool, String, String)>,
  joins: Vec<(String, String)>,
}

#[tokio::test]
#[ignore = "requires Node.js and enhanced-resolve installed by CI-Resolver"]
async fn absolute_requests_match_enhanced_resolve() {
  let tmp = tempfile::tempdir().expect("create fixture directory");
  let root = dunce::canonicalize(tmp.path())
    .expect("canonical fixture path")
    .assert_utf8();
  let output = Command::new("node")
    .arg("tests/enhanced_resolve.cjs")
    .arg(&root)
    .stderr(std::process::Stdio::inherit())
    .output()
    .expect("run enhanced-resolve");
  assert!(output.status.success());
  let reference: Reference =
    serde_json::from_slice(&output.stdout).expect("enhanced-resolve results");
  let app = root.join("app");
  for (symlinks, request, expected) in reference.resolutions {
    let resolver = Resolver::new(ResolveOptions {
      symlinks,
      ..Default::default()
    });
    let result = resolver
      .resolve(&app, &request)
      .await
      .expect("resolve request");
    println!("symlinks={symlinks} {request} -> {}", result.path());
    assert_eq!(
      result.path().as_str(),
      expected,
      "{request}, symlinks={symlinks}"
    );
  }
  for (request, expected) in reference.joins {
    let path = Utf8Path::new(&request).normalize();
    println!("join {request} -> {path}");
    assert_eq!(path.as_str(), expected, "{request}");
  }
  #[cfg(windows)]
  {
    let relative = Utf8Path::new(r"C:..\file.js");
    println!(
      "Rspack normalizes drive-relative {relative} to {}",
      relative.normalize()
    );
  }
}
