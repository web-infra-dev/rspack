#![cfg(unix)]

use std::{
  fs, io,
  os::unix::fs::symlink,
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
};

use rspack_paths::AssertUtf8;
use rspack_resolver::{
  FileMetadata, FileSystem, InternedPath, ResolveContext, ResolveOptions, ResolverGeneric,
  Utf8Path, Utf8PathBuf,
};

struct UnreadableManifest {
  manifest: Utf8PathBuf,
  canonicalizations: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl FileSystem for UnreadableManifest {
  async fn read(&self, path: &Utf8Path) -> io::Result<Vec<u8>> {
    if path == self.manifest {
      return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::read(path)
  }

  async fn read_to_string(&self, path: &Utf8Path) -> io::Result<String> {
    String::from_utf8(self.read(path).await?).map_err(io::Error::other)
  }

  async fn metadata(&self, path: &Utf8Path) -> io::Result<FileMetadata> {
    fs::metadata(path).map(Into::into)
  }

  async fn symlink_metadata(&self, path: &Utf8Path) -> io::Result<FileMetadata> {
    fs::symlink_metadata(path).map(Into::into)
  }

  async fn canonicalize(&self, path: &Utf8Path) -> io::Result<Utf8PathBuf> {
    if path == self.manifest {
      self.canonicalizations.fetch_add(1, Ordering::Relaxed);
    }
    path.canonicalize_utf8()
  }
}

#[tokio::test]
async fn manifest_read_and_file_probe_share_one_realpath() -> io::Result<()> {
  let tmp = tempfile::tempdir()?;
  let root = tmp.path().canonicalize()?.assert_utf8();
  let manifest = root.join("package.json");
  let target = root.join("metadata.json");
  fs::write(root.join("entry.js"), "")?;
  fs::write(&target, "{}")?;
  symlink("metadata.json", &manifest)?;
  let canonicalizations = Arc::new(AtomicUsize::new(0));
  let resolver = ResolverGeneric::new_with_file_system(
    UnreadableManifest {
      manifest: manifest.clone(),
      canonicalizations: Arc::clone(&canonicalizations),
    },
    Default::default(),
  );

  let logical = resolver.clone_with_options(ResolveOptions {
    symlinks: false,
    ..Default::default()
  });
  let manifest_dep = InternedPath::from(&manifest);
  let target_dep = InternedPath::from(&target);

  // Reading the manifest fails, but a file probe can still see it.
  for (round, requests) in [
    ["./entry.js", "./package.json"],
    ["./package.json", "./entry.js"],
  ]
  .into_iter()
  .enumerate()
  {
    resolver.clear_cache();
    resolver
      .resolve(&root, "./entry.js")
      .await
      .expect("resolve without tracking");
    let mut ctx = ResolveContext::default();
    logical
      .resolve_with_context(&root, "./package.json", &mut ctx)
      .await
      .expect("keep logical path");
    assert!(ctx.file_dependencies.contains(&manifest_dep));
    assert!(!ctx.file_dependencies.contains(&target_dep));
    assert_eq!(canonicalizations.load(Ordering::Relaxed), round);

    for request in requests {
      let mut ctx = ResolveContext::default();
      let result = resolver
        .resolve_with_context(&root, request, &mut ctx)
        .await
        .expect("resolve file");
      let deps = if request == "./package.json" {
        assert_eq!(result.path(), target);
        &ctx.file_dependencies
      } else {
        &ctx.missing_dependencies
      };
      assert!(deps.contains(&manifest_dep));
      assert!(deps.contains(&target_dep));
      assert_eq!(canonicalizations.load(Ordering::Relaxed), round + 1);
    }
  }
  Ok(())
}
