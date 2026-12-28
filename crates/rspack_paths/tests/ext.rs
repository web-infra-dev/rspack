use rspack_paths::{Utf8Path, Utf8PathExt};

#[test]
fn relative_cow_preserves_relative_path_spelling() {
  for (base, target) in [
    ("/foo", "/foo/bar.js"),
    ("/foo", "/foo/bar/baz.js"),
    ("/foo", "/foobar/a.js"),
    ("/foo", "/foo/../bar.js"),
    ("/foo", "/foo/./bar.js"),
    ("/foo", "/foo//bar.js"),
    ("/foo", "/foo"),
    ("/", "/foo/bar.js"),
  ] {
    let target = Utf8Path::new(target);
    assert_eq!(
      target.relative_cow(base).as_str(),
      target.relative(base).as_str(),
      "{target} relative to {base}"
    );
  }
}

#[cfg(unix)]
#[test]
fn relative_cow_borrows_clean_descendants() {
  for target in ["/foo/bar.js", "/foo/bar/baz.js"] {
    assert!(matches!(
      Utf8Path::new(target).relative_cow("/foo"),
      std::borrow::Cow::Borrowed(_)
    ));
  }
}

#[cfg(windows)]
#[test]
fn relative_cow_handles_windows_drive_paths() {
  let base = r"C:\foo";
  let native = Utf8Path::new(r"C:\foo\src\a.js").relative_cow(base);
  assert_eq!(native.as_str(), r"src\a.js");
  assert!(matches!(native, std::borrow::Cow::Borrowed(_)));

  for (target, expected) in [
    (r"C:\foo/src/a.js", r"src\a.js"),
    (r"C:\foo\src/a.js", r"src\a.js"),
    (r"C:\FOO\a.js", "a.js"),
    (r"C:\foobar\a.js", r"..\foobar\a.js"),
    (r"C:\foo\..\a.js", r"..\a.js"),
    (r"D:\foo\a.js", r"D:\foo\a.js"),
  ] {
    assert_eq!(
      Utf8Path::new(target).relative_cow(base).as_str(),
      expected,
      "{target} relative to {base}"
    );
  }
}
