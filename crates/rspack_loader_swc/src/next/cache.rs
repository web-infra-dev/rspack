use std::{
  env, fs,
  hash::{DefaultHasher, Hash, Hasher},
  io::{self, ErrorKind, Read, Write},
  os::unix::fs::{DirBuilderExt, MetadataExt},
  sync::LazyLock,
};

use anyhow::Result;
use blake3::{Hasher as CacheHasher, KEY_LEN, OUT_LEN};
use rspack_paths::{Utf8Path, Utf8PathBuf};
use rustix::{
  fs::{Mode, OFlags, open},
  process::geteuid,
};
use swc_next_plugin_runtime::{ABI_VERSION, WasmPlugin, compose::Prepared};
use wasmtime::{Engine, Module};

static CACHE_KEY: LazyLock<Option<[u8; KEY_LEN]>> = LazyLock::new(|| {
  let result = load_or_create_key();
  if let Err(error) = &result {
    tracing::debug!(%error, "Could not access SWC Next Wasm cache key");
  }
  result.ok()
});

pub(super) fn load_or_compile(
  engine: &Engine,
  provider: &Prepared,
  plugins: &[WasmPlugin],
  cache_root: Option<&str>,
) -> Result<Module> {
  let cache = ModuleCache::new(engine, cache_root, provider, plugins);
  if let Some(cache) = &cache
    && let Some(entry) = cache.load()
    // SAFETY: The cache authenticates the unmodified Module::serialize output
    // for this engine, linker and plugin chain.
    && let Ok(module) = unsafe { Module::deserialize(engine, &entry) }
  {
    tracing::debug!(path = %cache.path, "Restored SWC Next Wasmtime module before relink");
    return Ok(module);
  }

  let linked = provider.relink(plugins)?;
  let module = Module::from_binary(engine, &linked)?;
  if let Some(cache) = cache {
    match module.serialize() {
      Ok(code) => cache.store(&code),
      Err(error) => tracing::debug!(%error, "Could not serialize SWC Next Wasm module"),
    }
  }
  Ok(module)
}

struct ModuleCache {
  path: Utf8PathBuf,
  authentication: CacheHasher,
}

impl ModuleCache {
  fn new(
    engine: &Engine,
    cache_root: Option<&str>,
    provider: &Prepared,
    plugins: &[WasmPlugin],
  ) -> Option<Self> {
    let key = CACHE_KEY.as_ref()?;
    // Options are supplied through the host import and do not affect linking.
    let runtime = option_env!("SWC_NEXT_LINKER_ID")?;
    let mut hash = CacheHasher::new();
    hash.update(&ABI_VERSION.to_le_bytes());
    hash.update(&(runtime.len() as u64).to_le_bytes());
    hash.update(runtime.as_bytes());
    hash.update(provider.provider_hash());
    for plugin in plugins {
      let plugin = plugin.bytes();
      hash.update(&(plugin.len() as u64).to_le_bytes());
      hash.update(plugin);
    }
    let mut compatibility = DefaultHasher::new();
    engine
      .precompile_compatibility_hash()
      .hash(&mut compatibility);
    let filename = format!("{:016x}-{}.cwasm", compatibility.finish(), hash.finalize());
    let directory = Utf8Path::new(cache_root.unwrap_or(".swc")).join("plugins/swc-next");
    let mut authentication = CacheHasher::new_keyed(key);
    authentication.update(filename.as_bytes());
    Some(Self {
      path: directory.join(filename),
      authentication,
    })
  }

  fn load(&self) -> Option<Vec<u8>> {
    let mut file = open_regular_file(self.path.as_std_path()).ok()?;
    let mut entry = Vec::new();
    // Keep the descriptor opened with NOFOLLOW and checked for a regular file.
    #[expect(clippy::verbose_file_reads)]
    file.read_to_end(&mut entry).ok()?;
    let module_len = entry.len().checked_sub(OUT_LEN)?;
    let (module, tag) = entry.split_at(module_len);
    if self.authentication.clone().update(module).finalize() != *tag {
      return None;
    }
    entry.truncate(module_len);
    Some(entry)
  }

  fn store(&self, code: &[u8]) {
    if let Err(error) = self.write(code) {
      tracing::debug!(path = %self.path, %error, "Could not cache SWC Next Wasm module");
    }
  }

  fn write(&self, code: &[u8]) -> Result<()> {
    let directory = self.path.parent().expect("cache file has parent directory");
    fs::DirBuilder::new()
      .recursive(true)
      .mode(0o700)
      .create(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(code)?;
    let tag = self.authentication.clone().update(code).finalize();
    file.write_all(tag.as_bytes())?;
    file.persist(&self.path)?;
    Ok(())
  }
}

fn load_or_create_key() -> Result<[u8; KEY_LEN]> {
  let home = env::home_dir().filter(|path| path.is_absolute());
  let home = fs::canonicalize(home.ok_or_else(|| anyhow::anyhow!("Missing user home directory"))?)?;
  let uid = geteuid().as_raw();
  let mut ancestors: Vec<_> = home.ancestors().collect();
  ancestors.reverse();
  for directory in ancestors {
    let metadata = fs::symlink_metadata(directory)?;
    anyhow::ensure!(
      metadata.is_dir()
        && (metadata.uid() == 0 || metadata.uid() == uid)
        && metadata.mode() & 0o022 == 0,
      "Untrusted user home directory ancestor: {}",
      directory.display()
    );
  }

  let path = home.join(".rspack-swc-next-cache-key");
  match read_key(&path, uid) {
    Ok(key) => Ok(key),
    Err(error) if error.kind() == ErrorKind::NotFound => {
      let mut key = [0; KEY_LEN];
      getrandom::fill(&mut key).map_err(|error| anyhow::anyhow!(error.to_string()))?;
      let mut file = tempfile::NamedTempFile::new_in(home)?;
      file.write_all(&key)?;
      match file.persist_noclobber(&path) {
        Ok(_) => Ok(key),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(read_key(&path, uid)?),
        Err(error) => Err(error.into()),
      }
    }
    Err(error) => Err(error.into()),
  }
}

fn read_key(path: impl rustix::path::Arg, uid: u32) -> io::Result<[u8; KEY_LEN]> {
  let mut file = open_regular_file(path)?;
  let metadata = file.metadata()?;
  if metadata.uid() != uid || metadata.mode() & 0o077 != 0 || metadata.len() != KEY_LEN as u64 {
    return Err(io::Error::new(
      ErrorKind::PermissionDenied,
      "Untrusted SWC Next Wasm cache key file",
    ));
  }
  let mut key = [0; KEY_LEN];
  file.read_exact(&mut key)?;
  Ok(key)
}

fn open_regular_file(path: impl rustix::path::Arg) -> io::Result<fs::File> {
  let file = fs::File::from(open(
    path,
    OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
    Mode::empty(),
  )?);
  if !file.metadata()?.is_file() {
    return Err(io::Error::new(
      ErrorKind::InvalidData,
      "Expected a regular file",
    ));
  }
  Ok(file)
}
