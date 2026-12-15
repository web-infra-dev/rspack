use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
};

use criterion::{BatchSize, Criterion};
use rspack_core::{
  CacheOptions, CompilerCache, MemoryCacheGenerations, Mode, PersistentCacheOptions, StorageOptions,
};
use rspack_fs::{NativeFileSystem, NoopFileSystem};
use rspack_paths::{AssertUtf8, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_tasks::{CompilerContext, within_compiler_context, within_compiler_context_sync};

use super::{bundle::basic_react, diagnostics::assert_no_compilation_errors};

static NEXT_CASE_ID: AtomicUsize = AtomicUsize::new(0);
const BENCHCASE_NAME: &str = "basic-react";
const INVALIDATION_TARGET: &str = "src/d0/f0.jsx";
const ORIGINAL_TEXT: &str = "Hello";
const UPDATED_TEXT: &str = "Hello from cache";

// This group measures filesystem-backed persistent-cache behavior with a fresh
// compiler instance. Setup seeds cache and prepares an isolated workspace; the
// timed closure only runs the restore build for that prepared workspace.
pub fn persistent_cache_restore_benchmark(c: &mut Criterion) {
  persistent_cache_benchmark_case(
    c,
    "rust@persistent_cache_restore@basic-react-development",
    false,
  );
}

pub fn persistent_cache_restore_after_single_file_change_benchmark(c: &mut Criterion) {
  persistent_cache_benchmark_case(
    c,
    "rust@persistent_cache_restore_after_single_file_change@basic-react-development",
    true,
  );
}

fn persistent_cache_benchmark_case(c: &mut Criterion, benchmark_id: &str, change_file: bool) {
  let mut group = c.benchmark_group("persistent_cache");
  let rt = rspack_benchmark::build_tokio_rt();

  group.bench_function(benchmark_id, |b| {
    // Criterion and CodSpeed drop both the input and output after timing.
    b.iter_batched_ref(
      || {
        let case = PreparedCase::new();
        rt.block_on(run_compiler(&case));
        if change_file {
          mutate_leaf_module(&case.project_dir);
        }
        case
      },
      |case| RestoreCheck {
        cache: rt.block_on(run_compiler(case)),
        expected_rebuilds: usize::from(change_file),
      },
      BatchSize::PerIteration,
    );
  });

  group.finish();
}

struct RestoreCheck {
  cache: CompilerCache,
  expected_rebuilds: usize,
}

impl Drop for RestoreCheck {
  fn drop(&mut self) {
    // A failed database open can silently fall back to a successful cold build.
    let stats = self.cache.cache_info();
    let modules = stats
      .get("|Compilation/modules")
      .expect("expected module cache statistics for the restore build");
    assert!(modules.reused > 0, "no modules restored: {modules:?}");
    assert_eq!(
      modules.stores, self.expected_rebuilds,
      "unexpected module rebuilds: {modules:?}"
    );
  }
}

struct PreparedCase {
  project_dir: PathBuf,
  cache_dir: PathBuf,
}

impl PreparedCase {
  fn new() -> Self {
    let project_dir = fresh_workspace_dir();
    let cache_dir = project_dir.join(".cache").join("persistent");
    let case = Self {
      project_dir,
      cache_dir,
    };
    copy_dir_all(&benchcase_dir(), &case.project_dir).unwrap();
    case
  }
}

impl Drop for PreparedCase {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.project_dir);
  }
}

#[allow(clippy::disallowed_methods)]
// The invalidation scenario intentionally uses a tiny deterministic text change:
// it is cheap to apply during setup and represents a narrow single-file edit.
fn mutate_leaf_module(project_dir: &Path) {
  let target = project_dir.join(INVALIDATION_TARGET);
  let source = fs::read_to_string(&target).unwrap();
  let updated = source.replace(ORIGINAL_TEXT, UPDATED_TEXT);

  assert_ne!(
    source, updated,
    "expected {target} to contain {ORIGINAL_TEXT}"
  );

  fs::write(&target, updated).unwrap();
}

// Use a fresh compiler for each build and flush all writes before returning.
async fn run_compiler(case: &PreparedCase) -> CompilerCache {
  let compiler_context = Arc::new(CompilerContext::new());
  let mut compiler = within_compiler_context_sync(compiler_context.clone(), || {
    persistent_compiler(&case.project_dir, &case.cache_dir)
      .build()
      .unwrap()
  });

  within_compiler_context(compiler_context, async move {
    compiler.run().await.unwrap();
    assert_no_compilation_errors(&compiler.compilation, "persistent cache benchmark build");
    compiler.close().await.unwrap();
    compiler.compilation.cache.clone()
  })
  .await
}

// Reuse the existing `basic-react` benchmark builder, but replace the cache
// configuration so all builds go through filesystem-backed persistent cache in
// the sample-local cache directory.
fn persistent_compiler(project_dir: &Path, cache_dir: &Path) -> rspack::builder::CompilerBuilder {
  let mut builder = basic_react::compiler();
  builder
    .context(project_dir.as_str().to_string())
    .mode(Mode::Development)
    .cache(CacheOptions::Persistent(PersistentCacheOptions {
      // The Rust builder does not use the fixture's JS config or its plugins.
      build_dependencies: vec![project_dir.join("package.json")],
      version: String::new(),
      storage: StorageOptions::FileSystem {
        directory: cache_dir.to_path_buf(),
        // Keep the compiler database alongside the shared `loader` database.
        location: cache_dir.join("development"),
      },
      portable: false,
      readonly: false,
      max_age: 0,
      max_memory_generations: Some(MemoryCacheGenerations::Unlimited),
    }))
    .input_filesystem(Arc::new(NativeFileSystem::new(false)))
    .output_filesystem(Arc::new(NoopFileSystem));
  builder
}

fn benchcase_dir() -> PathBuf {
  benchcases_root_dir().join(BENCHCASE_NAME)
}

fn benchcases_root_dir() -> PathBuf {
  let benchcases_dir = std::env::var("RSPACK_BENCHCASES_DIR")
    .expect("RSPACK_BENCHCASES_DIR must be set to an absolute path");
  PathBuf::from(benchcases_dir).canonicalize_utf8().unwrap()
}

// Workspaces are created under the shared benchcases root so fixture-internal
// relative symlinks resolve the same way they do in the original checkout.
fn fresh_workspace_dir() -> PathBuf {
  let workspace_dir = benchcases_root_dir().join(format!(
    ".persistent-cache-bench-{}-{}",
    std::process::id(),
    NEXT_CASE_ID.fetch_add(1, Ordering::Relaxed)
  ));
  let _ = fs::remove_dir_all(&workspace_dir);
  fs::create_dir_all(&workspace_dir).unwrap();
  workspace_dir
}

// Recursive copy that preserves symlinks. The bench fixture uses symlinked
// `node_modules` entries, so following links here would silently change the
// layout being benchmarked.
fn copy_dir_all(from: &Path, to: &Path) -> std::io::Result<()> {
  fs::create_dir_all(to)?;

  for entry in fs::read_dir(from)? {
    let entry = entry?;
    let destination = to.join(entry.file_name().assert_utf8());
    let file_type = entry.file_type()?;

    if file_type.is_symlink() {
      copy_symlink(&entry.path().assert_utf8(), &destination)?;
    } else if file_type.is_dir() {
      copy_dir_all(&entry.path().assert_utf8(), &destination)?;
    } else if file_type.is_file() {
      fs::copy(entry.path(), destination)?;
    }
  }

  Ok(())
}

#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> std::io::Result<()> {
  use std::os::unix::fs::symlink;

  symlink(fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_symlink(from: &Path, to: &Path) -> std::io::Result<()> {
  use std::os::windows::fs::{symlink_dir, symlink_file};

  let target = fs::read_link(from)?;
  let metadata = fs::metadata(from)?;
  if metadata.is_dir() {
    symlink_dir(target, to)
  } else {
    symlink_file(target, to)
  }
}
