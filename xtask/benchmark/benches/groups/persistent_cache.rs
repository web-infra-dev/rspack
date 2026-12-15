use std::{
  cell::RefCell,
  fs,
  sync::{
    Arc, Once,
    atomic::{AtomicUsize, Ordering},
  },
};

use criterion::{BatchSize, Criterion};
use rspack_core::{
  CacheOptions, Compilation, MemoryCacheGenerations, Mode, PersistentCacheOptions, StorageOptions,
};
use rspack_fs::{NativeFileSystem, NoopFileSystem};
use rspack_paths::{AssertUtf8, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_tasks::{CompilerContext, within_compiler_context, within_compiler_context_sync};

use super::{bundle::basic_react, diagnostics::assert_no_compilation_errors};

static NEXT_CASE_ID: AtomicUsize = AtomicUsize::new(0);
const BENCHCASE_NAME: &str = "basic-react";
const CONFIG_FILE: &str = "rspack.config.js";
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
    |_| {},
  );
}

pub fn persistent_cache_restore_after_single_file_change_benchmark(c: &mut Criterion) {
  persistent_cache_benchmark_case(
    c,
    "rust@persistent_cache_restore_after_single_file_change@basic-react-development",
    |measured_case| {
      mutate_leaf_module(&measured_case.project_dir);
    },
  );
}

fn persistent_cache_benchmark_case<F>(
  c: &mut Criterion,
  benchmark_id: &str,
  prepare_restore_case: F,
) where
  F: Fn(&PreparedCase),
{
  let mut group = c.benchmark_group("persistent_cache");
  let rt = rspack_benchmark::build_tokio_rt();
  let pending_cleanup = RefCell::new(Vec::new());
  let smoke_check = Once::new();
  let prepare = || {
    let case = prepare_seeded_case();
    let cleanup_guard = PreparedCaseCleanup::new(case.workspace_dir.clone());
    rt.block_on(run_compiler(&case, |_| {}));
    prepare_restore_case(&case);
    (case, cleanup_guard)
  };

  group.bench_function(benchmark_id, |b| {
    smoke_check.call_once(|| {
      let (case, _cleanup_guard) = prepare();
      rt.block_on(run_compiler(&case, |compilation| {
        let cache = compilation.cache.cache_info();
        assert!(
          cache
            .get("|Compilation/modules")
            .is_some_and(|info| info.reused > 0),
          "{benchmark_id} expected to reuse cached modules: {cache:?}"
        );
      }));
    });

    b.iter_batched(
      || {
        cleanup_pending_workspaces(&pending_cleanup);
        let (case, cleanup_guard) = prepare();
        cleanup_guard.defer_to(&pending_cleanup);
        case
      },
      |case| {
        rt.block_on(run_compiler(&case, |_| {}));
      },
      BatchSize::PerIteration,
    );
  });

  group.finish();

  cleanup_pending_workspaces(&pending_cleanup);
}

struct PreparedCase {
  workspace_dir: PathBuf,
  project_dir: PathBuf,
  cache_dir: PathBuf,
}

struct PreparedCaseCleanup {
  workspace_dir: Option<PathBuf>,
}

impl PreparedCaseCleanup {
  fn new(workspace_dir: PathBuf) -> Self {
    Self {
      workspace_dir: Some(workspace_dir),
    }
  }

  fn defer_to(mut self, pending_cleanup: &RefCell<Vec<PathBuf>>) {
    if let Some(workspace_dir) = self.workspace_dir.take() {
      pending_cleanup.borrow_mut().push(workspace_dir);
    }
  }
}

impl Drop for PreparedCaseCleanup {
  fn drop(&mut self) {
    if let Some(workspace_dir) = self.workspace_dir.take() {
      let _ = fs::remove_dir_all(workspace_dir);
    }
  }
}

// Create an isolated copy of the shared benchmark fixture plus a sample-local
// cache directory. Each sample gets its own workspace so source edits and cache
// contents never bleed across samples.
fn prepare_seeded_case() -> PreparedCase {
  let workspace_dir = fresh_workspace_dir();
  let project_dir = workspace_dir.clone();
  let source_dir = benchcase_dir();
  let cache_dir = workspace_dir.join(".cache").join("persistent");

  copy_dir_all(&source_dir, &project_dir).unwrap();

  PreparedCase {
    workspace_dir,
    project_dir,
    cache_dir,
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

// Each build uses a fresh compiler so only the filesystem cache survives.
async fn run_compiler(case: &PreparedCase, check: impl FnOnce(&Compilation)) {
  let compiler_context = std::sync::Arc::new(CompilerContext::new());
  let mut compiler = within_compiler_context_sync(compiler_context.clone(), || {
    persistent_compiler(&case.project_dir, &case.cache_dir)
      .build()
      .unwrap()
  });

  within_compiler_context(compiler_context, async move {
    compiler.run().await.unwrap();
    assert_no_compilation_errors(&compiler.compilation, "persistent cache benchmark build");
    compiler.close().await.unwrap();
    check(&compiler.compilation);
  })
  .await;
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
      build_dependencies: vec![project_dir.join(CONFIG_FILE)],
      version: String::new(),
      storage: StorageOptions::FileSystem {
        directory: cache_dir.to_path_buf(),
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

// Cleanup happens during setup/finalization rather than in the measured closure
// so filesystem deletion does not distort the reported benchmark time.
fn cleanup_pending_workspaces(pending_cleanup: &RefCell<Vec<PathBuf>>) {
  for workspace_dir in pending_cleanup.borrow_mut().drain(..) {
    let _ = fs::remove_dir_all(workspace_dir);
  }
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
