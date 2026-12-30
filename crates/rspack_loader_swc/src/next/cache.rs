use std::{
  env, fs,
  hash::{DefaultHasher, Hash, Hasher},
  io::{self, ErrorKind, Read, Write},
  os::unix::fs::{DirBuilderExt, MetadataExt},
  path::Path,
  sync::LazyLock,
};

use anyhow::Result;
use blake3::{Hasher as CacheHasher, KEY_LEN, OUT_LEN};
use rspack_paths::{Utf8Path, Utf8PathBuf};
use rustix::{
  fs::{Mode, OFlags, open},
  process::geteuid,
};
use swc_next_plugin_runtime::ABI_VERSION;
use wasmtime::{Engine, Module};

use super::plugins::PluginChain;

static CACHE_KEY: LazyLock<Option<[u8; KEY_LEN]>> = LazyLock::new(|| {
  let result = load_or_create_key();
  if let Err(error) = &result {
    tracing::debug!(%error, "Could not access SWC Next Wasm cache key");
  }
  result.ok()
});

pub(super) fn load_or_compile(
  engine: &Engine,
  chain: &PluginChain<'_>,
  cache_root: Option<&str>,
) -> Result<(Module, Vec<String>)> {
  let cache = ModuleCache::new(cache_root, chain, |hash| {
    let mut compatibility = DefaultHasher::new();
    engine
      .precompile_compatibility_hash()
      .hash(&mut compatibility);
    format!("{:016x}-{hash}.cwasm", compatibility.finish())
  });
  if let Some(cache) = &cache
    && let Some(entry) = cache.load()
    // SAFETY: The entry authenticates Wasmtime's serialized code and export
    // names for this engine, linker, and exact ordered plugin chain.
    && let Ok(module) = unsafe { Module::deserialize(engine, &entry.code) }
  {
    tracing::debug!(path = %cache.path, "Restored SWC Next Wasmtime module before relink");
    return Ok((module, entry.plugin_exports));
  }

  let linked = chain.link()?;
  let module = Module::from_binary(engine, &linked.wasm)?;
  if let Some(cache) = cache {
    match module.serialize() {
      Ok(code) => cache.store(&code, &linked.plugin_exports),
      Err(error) => tracing::debug!(%error, "Could not serialize SWC Next Wasm module"),
    }
  }
  Ok((module, linked.plugin_exports))
}

struct CachedModule {
  code: Vec<u8>,
  plugin_exports: Vec<String>,
}

struct ModuleCache {
  path: Utf8PathBuf,
  authentication: CacheHasher,
  plugin_count: usize,
}

impl ModuleCache {
  fn new(
    cache_root: Option<&str>,
    chain: &PluginChain<'_>,
    filename: impl FnOnce(blake3::Hash) -> String,
  ) -> Option<Self> {
    let key = CACHE_KEY.as_ref()?;
    // Options are supplied through the host import and do not affect linking.
    let runtime = option_env!("SWC_NEXT_LINKER_ID")?;
    let mut hash = CacheHasher::new();
    hash.update(&ABI_VERSION.to_le_bytes());
    hash.update(&(runtime.len() as u64).to_le_bytes());
    hash.update(runtime.as_bytes());
    for plugin in &chain.bytes {
      hash.update(&(plugin.len() as u64).to_le_bytes());
      hash.update(plugin);
    }
    let filename = filename(hash.finalize());
    let directory = Utf8Path::new(cache_root.unwrap_or(".swc")).join("plugins/swc-next");
    let mut authentication = CacheHasher::new_keyed(key);
    authentication.update(filename.as_bytes());
    Some(Self {
      path: directory.join(filename),
      authentication,
      plugin_count: chain.bytes.len(),
    })
  }

  // Layout: native code | JSON export names | reserved u64 | export length
  // (u64) | authentication tag. Reuse the read buffer for the native code.
  fn load(&self) -> Option<CachedModule> {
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
    let (payload, sizes) = module.split_last_chunk::<16>()?;
    if sizes[..8] != [0; 8] {
      return None;
    }
    let exports_len = usize::try_from(u64::from_le_bytes(sizes[8..].try_into().ok()?)).ok()?;
    let (code, exports) = payload.split_at(payload.len().checked_sub(exports_len)?);
    let plugin_exports: Vec<String> = serde_json::from_slice(exports).ok()?;
    if plugin_exports.len() != self.plugin_count {
      return None;
    }
    entry.truncate(code.len());
    Some(CachedModule {
      code: entry,
      plugin_exports,
    })
  }

  fn store(&self, code: &[u8], plugin_exports: &[String]) {
    let exports = serde_json::to_vec(plugin_exports).expect("serialize Wasm export names");
    if let Err(error) = self.write(&[
      code,
      &exports,
      &0_u64.to_le_bytes(),
      &(exports.len() as u64).to_le_bytes(),
    ]) {
      tracing::debug!(path = %self.path, %error, "Could not cache SWC Next Wasm module");
    }
  }

  fn write(&self, parts: &[&[u8]]) -> Result<()> {
    let directory = self.path.parent().expect("cache file has parent directory");
    fs::DirBuilder::new()
      .recursive(true)
      .mode(0o700)
      .create(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    let mut authentication = self.authentication.clone();
    for part in parts {
      file.write_all(part)?;
      authentication.update(part);
    }
    file.write_all(authentication.finalize().as_bytes())?;
    file.persist(&self.path)?;
    Ok(())
  }
}

fn load_or_create_key() -> Result<[u8; KEY_LEN]> {
  let home = env::home_dir().filter(|path| path.is_absolute());
  let home = fs::canonicalize(home.ok_or_else(|| anyhow::anyhow!("Missing user home directory"))?)?;
  let uid = geteuid().as_raw();
  let mut ancestors: Vec<&Path> = home.ancestors().collect();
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

fn read_key(path: &Path, uid: u32) -> io::Result<[u8; KEY_LEN]> {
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

fn open_regular_file(path: &Path) -> io::Result<fs::File> {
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
