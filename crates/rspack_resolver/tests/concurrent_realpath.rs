#![cfg(unix)]

use std::{
  fs, io,
  os::unix::fs::symlink,
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_resolver::{
  FileMetadata, FileSystem, ResolveContext, ResolverGeneric, Utf8Path, Utf8PathBuf,
};

struct ManifestFs {
  manifest: Utf8PathBuf,
  calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl FileSystem for ManifestFs {
  async fn read(&self, path: &Utf8Path) -> io::Result<Vec<u8>> {
    fs::read(path)
  }

  async fn read_to_string(&self, path: &Utf8Path) -> io::Result<String> {
    fs::read_to_string(path)
  }

  async fn metadata(&self, path: &Utf8Path) -> io::Result<FileMetadata> {
    fs::metadata(path).map(Into::into)
  }

  async fn symlink_metadata(&self, path: &Utf8Path) -> io::Result<FileMetadata> {
    fs::symlink_metadata(path).map(Into::into)
  }

  async fn canonicalize(&self, path: &Utf8Path) -> io::Result<Utf8PathBuf> {
    if path == self.manifest {
      self.calls.fetch_add(1, Ordering::Relaxed);
      // Let the other request reach the same link before this lookup completes.
      tokio::task::yield_now().await;
    }
    path.canonicalize_utf8()
  }
}

#[tokio::test]
async fn concurrent_lookups_share_the_manifest_target_after_untracked_resolution() -> io::Result<()>
{
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  let manifest = root.join("package.json");
  let target = root.join("manifest.json");
  fs::write(&target, "{}")?;
  symlink("manifest.json", &manifest)?;
  fs::write(root.join("entry.js"), "")?;
  let calls = Arc::new(AtomicUsize::new(0));
  let resolver = ResolverGeneric::new_with_file_system(
    ManifestFs {
      manifest: manifest.clone(),
      calls: Arc::clone(&calls),
    },
    Default::default(),
  );
  let entry = resolver
    .resolve(&root, "./entry.js")
    .await
    .expect("resolve entry");
  assert!(entry.package_json().is_some());
  assert_eq!(calls.load(Ordering::Relaxed), 0);

  let manifest = InternedPath::from(manifest);
  let target = InternedPath::from(target);
  let resolve = async || {
    let mut ctx = ResolveContext::default();
    resolver
      .resolve_with_context(&root, "./entry.js", &mut ctx)
      .await
      .expect("resolve entry with dependencies");
    assert!(ctx.file_dependencies.contains(&manifest));
    assert!(ctx.file_dependencies.contains(&target));
  };
  tokio::join!(resolve(), resolve());
  assert_eq!(calls.load(Ordering::Relaxed), 1);
  resolve().await;
  assert_eq!(calls.load(Ordering::Relaxed), 1);
  Ok(())
}
