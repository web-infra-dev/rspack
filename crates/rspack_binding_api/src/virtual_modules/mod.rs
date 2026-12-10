use std::sync::{Arc, RwLock};

use rspack_fs::FileMetadata;
use rspack_paths::Utf8Path;

pub trait VirtualFileStore: Send + Sync {
  fn write_file(&mut self, path: &Utf8Path, content: Vec<u8>);

  fn write_file_with_time(&mut self, path: &Utf8Path, content: Vec<u8>, mtime_ms: u64);

  fn get_file_content(&self, path: &Utf8Path) -> Option<&Vec<u8>>;

  fn get_file_metadata(&self, path: &Utf8Path) -> Option<FileMetadata>;

  fn read_dir(&self, path: &Utf8Path) -> Option<Vec<String>>;

  fn contains(&self, path: &Utf8Path) -> bool;
}

#[napi(js_name = "VirtualFileStore")]
pub struct JsVirtualFileStore(Arc<RwLock<dyn VirtualFileStore>>);

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct JsVirtualFile {
  pub path: String,
  pub content: String,
  pub mtime: Option<f64>,
}

pub(crate) fn write_js_virtual_file(store: &mut dyn VirtualFileStore, file: JsVirtualFile) {
  let path: &Utf8Path = file.path.as_str().into();
  let content = file.content.into();
  if let Some(mtime) = file
    .mtime
    .filter(|value| value.is_finite() && *value >= 0.0)
  {
    store.write_file_with_time(path, content, mtime.round() as u64);
  } else {
    store.write_file(path, content);
  }
}

#[napi]
impl JsVirtualFileStore {
  pub fn new(store: Arc<RwLock<dyn VirtualFileStore>>) -> Self {
    Self(store)
  }

  pub(crate) fn store(&self) -> Arc<RwLock<dyn VirtualFileStore>> {
    self.0.clone()
  }

  #[napi]
  pub fn write_virtual_file_sync(&self, path: String, content: String) {
    if let Ok(mut store) = self.0.write() {
      store.write_file(path.as_str().into(), content.into());
    }
  }

  #[napi]
  pub fn batch_write_virtual_files_sync(&self, files: Vec<JsVirtualFile>) {
    if let Ok(mut store) = self.0.write() {
      for f in files {
        write_js_virtual_file(&mut *store, f);
      }
    }
  }
}

mod fs;
pub use fs::VirtualFileSystem;

mod trie_store;
pub use trie_store::TrieVirtualFileStore;
