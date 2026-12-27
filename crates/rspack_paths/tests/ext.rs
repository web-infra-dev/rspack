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
