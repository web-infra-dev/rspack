use napi_derive::napi;
use rspack_plugin_rust::{RustNativeEntry, RustNativePluginOptions};

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawRustNativeEntry {
  pub name: String,
  /// Path to the crate's `Cargo.toml`, absolute or relative to `context`.
  pub manifest: String,
  /// Binary target to build when the crate has more than one.
  pub bin: Option<String>,
}

#[derive(Debug)]
#[napi(object, object_to_js = false)]
pub struct RawRustNativePluginOptions {
  pub entries: Vec<RawRustNativeEntry>,
  /// @default `true` in production mode
  pub release: Option<bool>,
  /// Cargo target directory, absolute or relative to `context`.
  pub target_dir: Option<String>,
  /// @default `"cargo"`
  pub cargo: Option<String>,
}

impl From<RawRustNativePluginOptions> for RustNativePluginOptions {
  fn from(value: RawRustNativePluginOptions) -> Self {
    Self {
      entries: value
        .entries
        .into_iter()
        .map(|entry| RustNativeEntry {
          name: entry.name,
          manifest: entry.manifest,
          bin: entry.bin,
        })
        .collect(),
      release: value.release,
      target_dir: value.target_dir,
      cargo: value.cargo,
    }
  }
}
