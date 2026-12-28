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
use rustix::{
  fs::{Mode, OFlags, open},
  process::geteuid,
};
use wasmtime_52::{Engine, Module};

static CACHE_KEY: LazyLock<Option<[u8; KEY_LEN]>> = LazyLock::new(|| {
  let result = load_or_create_key();
  if let Err(error) = &result {
    tracing::debug!(%error, "Could not access SWC Next Wasm cache key");
  }
  result.ok()
});

pub(super) fn load_or_compile(
  engine: &Engine,
  wasm: &[u8],
  cache_root: Option<&str>,
) -> Result<Module> {
  let Some(key) = CACHE_KEY.as_ref() else {
    return Ok(Module::from_binary(engine, wasm)?);
  };

  let directory = Path::new(cache_root.unwrap_or(".swc")).join("plugins/swc-next");
  let mut compatibility = DefaultHasher::new();
  engine
    .precompile_compatibility_hash()
    .hash(&mut compatibility);
  let wasm_hash = blake3::hash(wasm);
  let filename = format!("{:016x}-{wasm_hash}.cwasm", compatibility.finish());
  let path = directory.join(&filename);
  let mut authentication = CacheHasher::new_keyed(key);
  authentication.update(filename.as_bytes());
  if let Some(module) = load(engine, &path, authentication.clone()) {
    tracing::debug!(path = %path.display(), "Loaded SWC Next Wasm module from cache");
    return Ok(module);
  }

  let module = Module::from_binary(engine, wasm)?;
  if let Err(error) = store(&directory, &path, &module, authentication) {
    tracing::debug!(path = %path.display(), %error, "Could not cache SWC Next Wasm module");
  }
  Ok(module)
}

fn load(engine: &Engine, path: &Path, mut authentication: CacheHasher) -> Option<Module> {
  let mut file = open_regular_file(path).ok()?;
  let mut entry = Vec::new();
  file.read_to_end(&mut entry).ok()?;
  let module_len = entry.len().checked_sub(OUT_LEN)?;
  let (module, tag) = entry.split_at(module_len);
  if authentication.update(module).finalize() != *tag {
    return None;
  }
  // SAFETY: The tag authenticates this exact blob and its Wasm cache key.
  // We compute it only for `Module::serialize` output, using a private user key
  // kept outside the project cache directory.
  unsafe { Module::deserialize(engine, module) }.ok()
}

fn store(
  directory: &Path,
  path: &Path,
  module: &Module,
  mut authentication: CacheHasher,
) -> Result<()> {
  fs::DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(directory)?;

  let bytes = module.serialize()?;
  let mut file = tempfile::NamedTempFile::new_in(directory)?;
  file.write_all(&bytes)?;
  file.write_all(authentication.update(&bytes).finalize().as_bytes())?;
  file.persist(path)?;
  Ok(())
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
