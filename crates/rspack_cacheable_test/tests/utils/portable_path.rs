use camino::{Utf8Path, Utf8PathBuf};
use rspack_cacheable::{CacheableContext, cacheable, utils::PortablePath, with::As};
use rspack_loader_runner::{FileResource, ResourceData};

/// Test context with project_root
struct TestContext(Option<Utf8PathBuf>);

impl CacheableContext for TestContext {
  fn project_root(&self) -> Option<&Utf8Path> {
    self.0.as_deref()
  }
}

/// Test struct with multiple paths
#[cacheable]
#[derive(Debug, PartialEq, Eq)]
struct PathData {
  #[cacheable(with=As<PortablePath>)]
  path1: Utf8PathBuf,
  #[cacheable(with=As<PortablePath>)]
  path2: Utf8PathBuf,
}

#[test]
fn resource_uses_the_restored_portable_path() {
  let (old_root, new_root) = if cfg!(windows) {
    ("C:\\checkout-a", "D:\\checkout-b")
  } else {
    ("/checkout-a", "/checkout-b")
  };
  let old_root = Utf8PathBuf::from(old_root);
  let new_root = Utf8PathBuf::from(new_root);
  let old_path = old_root.join("src#icons").join("icon.svg");
  let new_path = new_root.join("src#icons").join("icon.svg");
  let request = |root: &Utf8Path| {
    let path = root.join("src\u{200b}#icons").join("icon.svg");
    format!("{path}?raw#preview")
  };
  let old_request = request(&old_root);
  let new_request = request(&new_root);
  let mut resource = ResourceData::new(FileResource::new(old_path));
  resource.set_query(Some("?raw".into()));
  resource.set_fragment(Some("#preview".into()));
  assert_eq!(resource.resource(), old_request);

  let bytes = rspack_cacheable::to_bytes(&resource, &TestContext(Some(old_root))).unwrap();
  let restored: ResourceData =
    rspack_cacheable::from_bytes(&bytes, &TestContext(Some(new_root))).unwrap();
  assert_eq!(restored.path(), Some(new_path.as_path()));
  assert_eq!(restored.resource(), new_request);
  assert_eq!(restored.query(), Some("?raw"));
  assert_eq!(restored.fragment(), Some("#preview"));
}

#[test]
#[cfg(not(windows))]
fn test_with_context() {
  let context = TestContext(Some(Utf8PathBuf::from("/home/user/project")));
  let new_context = TestContext(Some(Utf8PathBuf::from("/new/location")));

  // Test path inside project_root
  let inside_path = PathData {
    path1: Utf8PathBuf::from("/home/user/project/src/main.rs"),
    path2: Utf8PathBuf::from("/home/user/project/src/lib.rs"),
  };

  let bytes = rspack_cacheable::to_bytes(&inside_path, &context).unwrap();
  let new_data: PathData = rspack_cacheable::from_bytes(&bytes, &new_context).unwrap();
  assert_eq!(
    new_data.path1,
    Utf8PathBuf::from("/new/location/src/main.rs")
  );
  assert_eq!(
    new_data.path2,
    Utf8PathBuf::from("/new/location/src/lib.rs")
  );

  // Test path outside project_root (now uses relative paths with ..)
  let outside_path = PathData {
    path1: Utf8PathBuf::from("/usr/lib/a.so"),
    path2: Utf8PathBuf::from("/usr/lib/src/b.txt"),
  };
  let bytes = rspack_cacheable::to_bytes(&outside_path, &context).unwrap();
  let new_data: PathData = rspack_cacheable::from_bytes(&bytes, &new_context).unwrap();
  // The paths are now relative to project_root, so they get translated
  // /usr/lib/a.so relative to /home/user/project is ../../../usr/lib/a.so
  // When deserialized with /new/location as project_root:
  // /new/location/../../../usr/lib/a.so => /usr/lib/a.so (after normalization)
  assert_eq!(new_data, outside_path);
}

#[test]
#[cfg(not(windows))]
fn test_relative_path_outside_project() {
  // Test that paths outside project_root are converted to relative paths with ".."
  let context = TestContext(Some(Utf8PathBuf::from("/home/user/project")));

  let data = PathData {
    // /home/other/file.txt relative to /home/user/project => ../../other/file.txt
    path1: Utf8PathBuf::from("/home/other/file.txt"),
    // /etc/config.ini relative to /home/user/project => ../../../etc/config.ini
    path2: Utf8PathBuf::from("/etc/config.ini"),
  };

  let bytes = rspack_cacheable::to_bytes(&data, &context).unwrap();

  // Deserialize with different project_root
  let new_context = TestContext(Some(Utf8PathBuf::from("/workspace/app")));
  let new_data: PathData = rspack_cacheable::from_bytes(&bytes, &new_context).unwrap();

  // Paths maintain their relative structure from project_root:
  // ../../other/file.txt from /workspace/app => /workspace/other/file.txt
  // But due to normalization: /workspace/app/../../other/file.txt => /other/file.txt
  assert_eq!(new_data.path1, Utf8PathBuf::from("/other/file.txt"));
  // ../../../etc/config.ini from /workspace/app => /etc/config.ini
  assert_eq!(new_data.path2, Utf8PathBuf::from("/etc/config.ini"));
}

#[test]
#[cfg(windows)]
fn test_windows_path() {
  let context = TestContext(Some(Utf8PathBuf::from("C:\\Users\\test\\project")));

  let data = PathData {
    path1: Utf8PathBuf::from("C:\\Users\\test\\project\\src\\main.rs"),
    path2: Utf8PathBuf::from("C:\\Users\\test\\project\\src\\lib.rs"),
  };

  let bytes = rspack_cacheable::to_bytes(&data, &context).unwrap();

  // Deserialize on different Windows path
  let new_context = TestContext(Some(Utf8PathBuf::from("D:\\workspace")));
  let new_data: PathData = rspack_cacheable::from_bytes(&bytes, &new_context).unwrap();

  // Path separators should be normalized
  assert_eq!(
    new_data.path1,
    Utf8PathBuf::from("D:\\workspace\\src\\main.rs")
  );
  assert_eq!(
    new_data.path2,
    Utf8PathBuf::from("D:\\workspace\\src\\lib.rs")
  );
}

#[test]
#[cfg(windows)]
fn test_windows_path_without_context_uses_native_separators() {
  let context = TestContext(None);
  let data = PathData {
    path1: Utf8PathBuf::from("C:\\Users\\test\\project\\src\\main.rs"),
    path2: Utf8PathBuf::from("C:\\Users\\test\\project\\src\\lib.rs"),
  };

  let bytes = rspack_cacheable::to_bytes(&data, &context).unwrap();
  let new_data: PathData = rspack_cacheable::from_bytes(&bytes, &context).unwrap();

  assert_eq!(
    new_data.path1.as_str(),
    "C:\\Users\\test\\project\\src\\main.rs"
  );
  assert_eq!(
    new_data.path2.as_str(),
    "C:\\Users\\test\\project\\src\\lib.rs"
  );
}

#[test]
#[cfg(windows)]
fn test_windows_relative_paths_preserve_their_representation() {
  let context = TestContext(None);
  let data = PathData {
    path1: Utf8PathBuf::from("./build.txt"),
    path2: Utf8PathBuf::from("node_modules/"),
  };

  let bytes = rspack_cacheable::to_bytes(&data, &context).unwrap();
  let new_data: PathData = rspack_cacheable::from_bytes(&bytes, &context).unwrap();

  assert_eq!(new_data.path1.as_str(), "./build.txt");
  assert_eq!(new_data.path2.as_str(), "node_modules/");
}
