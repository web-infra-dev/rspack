use std::num::NonZeroUsize;

use rspack_fs::{NativeFileSystem, ReadableFileSystem};
use rspack_paths::Utf8Path;

#[test]
fn reads_small_file_when_size_hint_exceeds_capacity_limit() {
  let fs = NativeFileSystem::new(false);
  let path = Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
  // Exceed Vec<u8>'s isize::MAX limit on both 32-bit and 64-bit runners.
  let bytes = fs
    .read_sync_with_size_hint(&path, Some(NonZeroUsize::MAX))
    .expect("a failed reservation should not prevent reading the file");
  assert_eq!(bytes, include_bytes!("../Cargo.toml"));
}
