fn main() {
  println!("cargo::rerun-if-changed=build.rs");
  #[cfg(feature = "plugin")]
  if std::env::var_os("CARGO_CFG_UNIX").is_some()
    && std::env::var("CARGO_CFG_TARGET_ENDIAN").as_deref() == Ok("little")
    && let Some(id) = swc_next_linker_id()
  {
    println!("cargo::rustc-env=SWC_NEXT_LINKER_ID={id}");
  }
}

// The provider hash alone does not identify the implementation of relink().
#[cfg(feature = "plugin")]
fn swc_next_linker_id() -> Option<String> {
  use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
  };
  let root = fs::canonicalize("../..").ok()?;
  println!("cargo::rerun-if-changed=../../Cargo.toml");
  let manifest = cargo_toml::Manifest::from_slice(&fs::read(root.join("Cargo.toml")).ok()?).ok()?;
  let workspace = manifest.workspace?;
  let dep = workspace
    .dependencies
    .get("swc_next_plugin_runtime")?
    .detail()?;
  if let Some(rev) = &dep.rev {
    return Some(rev.clone());
  }

  if dep.path.is_none() {
    // Only exact registry versions identify the relinker unambiguously.
    return dep
      .version
      .as_ref()?
      .to_string()
      .strip_prefix('=')
      .map(str::to_owned);
  }

  // Local SWC Next builds have no pinned revision.
  let runtime = root.join(dep.path.as_ref()?).join("src");
  let mut hash = DefaultHasher::new();
  for name in [
    "prebuilt/provider.wasm",
    "lib.rs",
    "compose.rs",
    "compose/layout.rs",
  ] {
    let path = runtime.join(name);
    println!("cargo::rerun-if-changed={}", path.display());
    fs::read(path).ok()?.hash(&mut hash);
  }
  Some(format!("{:016x}", hash.finish()))
}
