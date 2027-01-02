use std::borrow::Cow;

use rspack_paths::{AssertUtf8, Utf8Path, Utf8PathExt, parent_path};

#[test]
fn parent_path_preserves_parent_spelling() {
  for input in [
    "",
    "/",
    "///",
    "/./.",
    "entry.js",
    "/entry.js",
    ".",
    "..",
    "./entry.js",
    "../src/..",
    "/src/../entry.js",
    "src//./entry.js/./",
    "/./src//lib/entry.js",
    "src/.../.hidden",
    "目录/入口 🌍.js",
    r"src/dir\entry.js",
    r"C:\src\entry.js",
    r"\\server\share\entry.js",
  ] {
    let path = Utf8Path::new(input);
    // Compare strings because Unix cache keys retain separators and dots that path equality ignores.
    assert_eq!(
      parent_path(path).map(Utf8Path::as_str),
      path.parent().map(Utf8Path::as_str),
      "{input:?}"
    );
  }
}

#[test]
fn join_child_preserves_path_spelling() {
  #[cfg(not(windows))]
  let cases = [
    ("", "entry.js", "entry.js"),
    ("/foo", "", "/foo/"),
    ("/foo/", "入口 🌍.js", "/foo/入口 🌍.js"),
    ("/foo", "./src/../a.js", "/foo/./src/../a.js"),
    ("/foo", "/bar", "/bar"),
  ];
  #[cfg(windows)]
  let cases = [
    ("", "entry.js", "entry.js"),
    (r"C:\foo", "", r"C:\foo\"),
    (r"C:\foo\", "入口 🌍.js", r"C:\foo\入口 🌍.js"),
    (r"C:\foo", "./src/../a.js", r"C:\foo\./src/../a.js"),
    (r"C:\foo", r"\bar", r"C:\bar"),
    (r"C:\foo", r"D:\bar", r"D:\bar"),
  ];

  for (base, child, expected) in cases {
    assert_eq!(
      Utf8Path::new(base).join_child(child).as_str(),
      expected,
      "joining {child:?} onto {base:?}"
    );
  }
}

#[test]
fn to_slash_only_converts_native_separators() {
  let path = Utf8Path::new("src//./入口 🌍.js");
  assert!(matches!(
    path.to_slash(),
    Cow::Borrowed("src//./入口 🌍.js")
  ));

  #[cfg(unix)]
  assert!(matches!(
    Utf8Path::new(r"foo\bar").to_slash(),
    Cow::Borrowed(r"foo\bar")
  ));

  #[cfg(windows)]
  for (path, expected) in [
    (r"C:\foo/src\..\a.js", "C:/foo/src/../a.js"),
    (r"\\server\share\a.js", "//server/share/a.js"),
    (r"\\?\C:\foo\a.js", "//?/C:/foo/a.js"),
  ] {
    assert_eq!(Utf8Path::new(path).to_slash(), expected);
  }
}

#[test]
fn normalize_resolves_components_without_crossing_roots() {
  #[cfg(not(windows))]
  let cases = [
    ("../src/./a.js", "../src/a.js"),
    ("src/../../a.js", "../a.js"),
    ("../a/../../b", "../../b"),
    ("bar/foo../", "bar/foo../"),
    ("assets.v1/", "assets.v1/"),
    ("a/../", "./"),
    ("foo/.", "foo"),
    ("//", "/"),
    ("/foo/../", "/"),
    ("src//lib///", "src/lib/"),
    ("/../../foo", "/foo"),
    ("/foo/..", "/"),
    (r"src\..\a.js", r"src\..\a.js"),
  ];
  #[cfg(windows)]
  let cases = [
    ("../src/./a.js", r"..\src\a.js"),
    ("src/../../a.js", r"..\a.js"),
    ("../a/../../b", r"..\..\b"),
    ("bar/foo../", r"bar\foo..\"),
    ("assets.v1/", r"assets.v1\"),
    (r"assets.v1\", r"assets.v1\"),
    ("a/../", r".\"),
    ("foo/.", "foo"),
    ("C:/", r"C:\"),
    (r"C:\", r"C:\"),
    (r"C:/src\assets.v1\", r"C:\src\assets.v1\"),
    (r"C:src\..\", r"C:.\"),
    (r"\\?\C:\src\", r"\\?\C:\src\"),
    (r"C:\foo\..\", r"C:\"),
    (r"\\server\share\dir//", r"\\server\share\dir\"),
    (r"\\server\share\", r"\\server\share\"),
    ("src//lib///", r"src\lib\"),
    (r"C:\..\..\foo", r"C:\foo"),
    (r"C:\foo\..", r"C:\"),
    (r"C:/foo\src/../a.js", r"C:\foo\a.js"),
    (r"\\server\share\..\a.js", r"\\server\share\a.js"),
    (r"C:src\..", "C:."),
  ];

  for (path, expected) in [
    ("", "."),
    (".", "."),
    ("a/..", "."),
    ("./.env", ".env"),
    ("...", "..."),
    ("./src/../入口 🌍.js", "入口 🌍.js"),
  ]
  .into_iter()
  .chain(cases)
  {
    assert_eq!(
      Utf8Path::new(path).normalize().as_str(),
      expected,
      "{path:?}"
    );
  }
}

#[cfg(windows)]
#[test]
fn windows_normalization_preserves_prefixes_and_root_boundaries() {
  for (input, normalized, resolved) in [
    ("C:", "C:.", "C:."),
    (r"c:项目\..\..\src/", r"c:..\src\", r"c:..\src"),
    (r"\a\..\..\src\\", r"\src\", r"\src"),
    (
      r"//server/share/dir/../../",
      r"\\server\share\",
      r"\\server\share\",
    ),
    (r"\\.\pipe\foo\..\bar", r"\\.\pipe\bar", r"\\.\pipe\bar"),
    (r"\\?\C:\a/b\", r"\\?\C:\a/b\", r"\\?\C:\a/b"),
  ] {
    let path = Utf8Path::new(input);
    assert_eq!(path.normalize().as_str(), normalized, "{input}");
    assert_eq!(
      rspack_paths::normalize_for_resolution(path).as_str(),
      resolved,
      "{input}"
    );
  }
}

#[cfg(unix)]
#[test]
fn unix_normalization_preserves_unresolved_parents_and_root() {
  for (input, normalized, resolved) in [
    ("src/..cache/.../", "src/..cache/.../", "src/..cache/..."),
    ("项目/src/../../", "./", "."),
    ("a/b/../../../c/../../", "../../", "../.."),
    ("/项目/src/../../../.env//", "/.env/", "/.env"),
    ("/a/b/../../../", "/", "/"),
  ] {
    let path = Utf8Path::new(input);
    assert_eq!(path.normalize().as_str(), normalized, "{input}");
    assert_eq!(
      rspack_paths::normalize_for_resolution(path).as_str(),
      resolved,
      "{input}"
    );
  }
}

#[test]
fn relative_paths_preserve_component_boundaries_and_spelling() {
  #[cfg(not(windows))]
  let cases = [
    ("/foo", "/foo/bar.js", "bar.js"),
    ("/foo", "/foo/bar/baz.js", "bar/baz.js"),
    ("/foo", "/foobar/a.js", "../foobar/a.js"),
    ("/foo", "/FOO/a.js", "../FOO/a.js"),
    ("/foo", "/foo/../bar.js", "../bar.js"),
    ("/foo", "/foo/./bar.js", "bar.js"),
    ("/foo", "/foo//bar.js", "bar.js"),
    ("/foo", "/foo/src//a.js", "src//a.js"),
    ("/foo", "/foo/src/", "src/"),
    ("/foo", "/foo", ""),
    ("/foo/src", "/foo", ".."),
    ("/var/lib", "/bin", "../../bin"),
    ("/var/", "/var/lib", "lib"),
    ("/", "/foo/bar.js", "foo/bar.js"),
    ("/项目", "/项目/入口 🌍.js", "入口 🌍.js"),
  ];
  #[cfg(windows)]
  let cases = [
    (r"C:\foo", r"C:\foo\src\a.js", r"src\a.js"),
    (r"C:\foo", r"C:\foo/src/a.js", r"src\a.js"),
    (r"C:\foo", r"C:\foo\src/a.js", r"src\a.js"),
    (r"C:\foo", r"C:\FOO\a.js", "a.js"),
    (r"C:\foo", r"c:\foo\a.js", "a.js"),
    (r"C:\foo", r"C:\foobar\a.js", r"..\foobar\a.js"),
    (r"C:\foo", r"C:\foo\..\a.js", r"..\a.js"),
    (r"C:\foo", r"C:\foo\.\a.js", "a.js"),
    (r"C:\foo", r"C:\foo\\a.js", "a.js"),
    (r"C:\foo", r"C:\foo", ""),
    (r"C:\foo\src", r"C:\foo", ".."),
    (r"C:\var\lib", r"C:\bin", r"..\..\bin"),
    (r"C:\var\", r"C:\var\lib", "lib"),
    (r"C:\", r"C:\foo\a.js", r"foo\a.js"),
    (r"C:\foo", r"D:\foo\a.js", r"D:\foo\a.js"),
    (r"\\server\share", r"\\server\share\src\a.js", r"src\a.js"),
    (
      r"\\server\share",
      r"\\server\other\a.js",
      r"\\server\other\a.js",
    ),
    (r"\\?\C:\foo", r"\\?\C:\foo\src\a.js", r"src\a.js"),
  ];

  // Path equality ignores some differences in separators and dot components.
  for (base, target, expected) in [("src", "./src/a.js", "a.js"), ("src/./lib", "src", "..")]
    .into_iter()
    .chain(cases)
  {
    let target = Utf8Path::new(target);
    assert_eq!(
      target.relative(base).as_str(),
      expected,
      "{target} relative to {base}"
    );
    assert_eq!(
      target.relative_cow(base).as_str(),
      expected,
      "{target} relative to {base}"
    );
  }
}

#[test]
fn clean_paths_can_be_borrowed() {
  let dir = if cfg!(windows) {
    r"assets.v1\"
  } else {
    "assets.v1/"
  };
  assert!(matches!(Utf8Path::new(dir).normalize(), Cow::Borrowed(_)));

  #[cfg(not(windows))]
  let (base, paths) = ("/foo", ["/foo/bar.js", "/foo/bar/baz.js"]);
  #[cfg(windows)]
  let (base, paths) = (r"C:\foo", [r"C:\foo\bar.js", r"C:\foo\src\a.js"]);

  for path in paths {
    let path = Utf8Path::new(path);
    for result in [
      path.normalize(),
      path.absolutize(),
      path.absolutize_with(base),
    ] {
      assert_eq!(result.as_str(), path.as_str());
      assert!(matches!(result, Cow::Borrowed(_)), "{path}");
    }
    #[cfg(any(unix, windows))]
    assert!(matches!(path.relative_cow(base), Cow::Borrowed(_)));
  }
}

#[test]
fn absolutize_resolves_relative_paths_from_the_current_directory() {
  let cwd = std::env::current_dir()
    .expect("current directory")
    .assert_utf8();
  let expected = cwd.join("entry.js");
  assert_eq!(
    Utf8Path::new("./src/../entry.js").absolutize().as_str(),
    expected.as_str()
  );
  assert_eq!(
    Utf8Path::new("../entry.js").absolutize_with("src").as_str(),
    expected.as_str()
  );
}

#[test]
fn absolutize_with_normalizes_the_joined_path_or_absolute_input() {
  #[cfg(not(windows))]
  let cases = [
    ("/foo", "", "/foo"),
    ("/foo", "assets.v1/", "/foo/assets.v1"),
    ("/foo", "src/a.js", "/foo/src/a.js"),
    ("/foo/./src", "../a.js", "/foo/a.js"),
    ("/foo", "../../a.js", "/a.js"),
    ("/foo", "/bar/", "/bar"),
    ("/foo", "/bar/./a.js", "/bar/a.js"),
  ];
  #[cfg(windows)]
  let cases = [
    (r"C:\foo", "", r"C:\foo"),
    (r"C:\foo", "assets.v1/", r"C:\foo\assets.v1"),
    (r"C:\foo", "src/a.js", r"C:\foo\src\a.js"),
    (r"C:\foo\.\src", "../a.js", r"C:\foo\a.js"),
    (r"C:\foo", "../../a.js", r"C:\a.js"),
    (r"C:\foo", r"\bar\a.js", r"C:\bar\a.js"),
    (r"C:\foo", r"D:\bar\", r"D:\bar"),
    (r"C:\foo", r"D:\bar\.\a.js", r"D:\bar\a.js"),
    (r"D:\base", "C:file", r"C:\file"),
    (r"\\server\share\dir", r"..\file", r"\\server\share\file"),
  ];

  for (base, path, expected) in cases {
    assert_eq!(
      Utf8Path::new(path).absolutize_with(base).as_str(),
      expected,
      "{path:?} with base {base:?}"
    );
  }
}
