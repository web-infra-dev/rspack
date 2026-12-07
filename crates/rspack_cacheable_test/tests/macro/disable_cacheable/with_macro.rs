use std::path::PathBuf;

use rspack_cacheable::{disable_cacheable, with::AsPreset};

#[disable_cacheable]
struct FileInfo {
  #[cacheable(with=AsPreset)]
  path: PathBuf,
}

#[test]
fn with_macro() {
  let data = FileInfo {
    path: PathBuf::default(),
  };
  assert_eq!(data.path, PathBuf::default())
}
