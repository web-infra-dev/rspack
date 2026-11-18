mod cargo;

use std::{
  env::consts::{ARCH, EXE_SUFFIX, OS},
  path::PathBuf,
  sync::{Arc, Mutex},
};

use rspack_core::{
  AssetInfo, Compilation, CompilationAsset, CompilationProcessAssets, CompilerAfterEmit, Logger,
  Mode, Plugin,
  rspack_sources::{BoxSource, RawBufferSource, RawStringSource, SourceExt},
};
use rspack_error::{Diagnostic, Result, ToStringResultToRspackResultExt};
use rspack_fs::FilePermissions;
use rspack_hook::{plugin, plugin_hook};
use rustc_hash::FxHashMap;

use crate::cargo::{BuildRequest, Inputs, Level, Message};

#[derive(Debug, Clone)]
pub struct RustNativeEntry {
  pub name: String,
  pub manifest: String,
  pub bin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RustNativePluginOptions {
  pub entries: Vec<RustNativeEntry>,
  pub release: Option<bool>,
  pub target_dir: Option<String>,
  pub cargo: Option<String>,
}

#[derive(Debug)]
struct CachedBuild {
  fingerprint: u64,
  inputs: Inputs,
  warnings: Vec<Message>,
  source: BoxSource,
}

enum Outcome {
  Fresh(Arc<CachedBuild>),
  Built(cargo::BuildOutput),
}

#[plugin]
#[derive(Debug)]
pub struct RustNativePlugin {
  options: RustNativePluginOptions,
  cache: Mutex<FxHashMap<String, Arc<CachedBuild>>>,
  emitted: Mutex<Vec<String>>,
}

impl RustNativePlugin {
  pub fn new(options: RustNativePluginOptions) -> Self {
    Self::new_inner(options, Default::default(), Default::default())
  }
}

#[plugin_hook(CompilationProcessAssets for RustNativePlugin, stage = Compilation::PROCESS_ASSETS_STAGE_ADDITIONAL)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  let logger = compilation.get_logger("rspack.RustNativePlugin");
  let release = self
    .options
    .release
    .unwrap_or(matches!(compilation.options.mode, Mode::Production));
  let context: PathBuf = compilation.options.context.as_path().as_std_path().into();

  for entry in &self.options.entries {
    let request = BuildRequest {
      cargo: self.options.cargo.clone().unwrap_or_else(|| "cargo".into()),
      manifest: context.join(&entry.manifest),
      bin: entry.bin.clone(),
      release,
      target_dir: self
        .options
        .target_dir
        .as_ref()
        .map(|dir| context.join(dir)),
    };
    let previous = self
      .cache
      .lock()
      .expect("failed to obtain lock of `cache`")
      .get(&entry.name)
      .cloned();

    let start = logger.time("cargo build");
    let outcome = tokio::task::spawn_blocking(move || match previous {
      Some(previous)
        if cargo::fingerprint(&request, &previous.inputs.files) == previous.fingerprint =>
      {
        Outcome::Fresh(previous)
      }
      _ => Outcome::Built(cargo::build(&request)),
    })
    .await
    .to_rspack_result()?;
    logger.time_end(start);

    let built = match outcome {
      Outcome::Fresh(previous) => {
        logger.log(format!("reused the previous build of `{}`", entry.name));
        previous
      }
      Outcome::Built(output) => {
        let (errors, warnings): (Vec<_>, Vec<_>) = output
          .messages
          .into_iter()
          .partition(|message| message.level == Level::Error);
        compilation.extend_diagnostics(errors.into_iter().map(|message| {
          Diagnostic::error(
            format!("Rust build of `{}` failed", entry.name),
            message.text,
          )
        }));

        let Some(executable) = output.executable else {
          self
            .cache
            .lock()
            .expect("failed to obtain lock of `cache`")
            .remove(&entry.name);
          add_inputs(compilation, &output.inputs);
          continue;
        };
        let built = Arc::new(CachedBuild {
          fingerprint: output.fingerprint,
          inputs: output.inputs,
          warnings,
          source: RawBufferSource::from(executable).boxed(),
        });
        self
          .cache
          .lock()
          .expect("failed to obtain lock of `cache`")
          .insert(entry.name.clone(), built.clone());
        built
      }
    };

    add_inputs(compilation, &built.inputs);
    compilation.extend_diagnostics(built.warnings.iter().map(|message| {
      Diagnostic::warn(
        format!("Rust build of `{}`", entry.name),
        message.text.clone(),
      )
    }));

    let filename = format!("{}{EXE_SUFFIX}", entry.name);
    let descriptor = serde_json::json!({
      "executable": filename,
      "os": OS,
      "arch": ARCH,
      "profile": if release { "release" } else { "debug" },
    });
    compilation.emit_asset(
      format!("{}.native.json", entry.name),
      CompilationAsset::new(
        Some(RawStringSource::from(descriptor.to_string()).boxed()),
        AssetInfo::default(),
      ),
    );
    compilation.emit_asset(
      filename.clone(),
      CompilationAsset::new(Some(built.source.clone()), AssetInfo::default()),
    );
    self
      .emitted
      .lock()
      .expect("failed to obtain lock of `emitted`")
      .push(filename);
  }

  Ok(())
}

// `AssetInfo` cannot carry a file mode, so the executable bit is applied once the file is on disk.
#[plugin_hook(CompilerAfterEmit for RustNativePlugin)]
async fn after_emit(&self, compilation: &mut Compilation) -> Result<()> {
  let emitted = std::mem::take(
    &mut *self
      .emitted
      .lock()
      .expect("failed to obtain lock of `emitted`"),
  );
  let logger = compilation.get_logger("rspack.RustNativePlugin");
  for filename in emitted {
    let path = compilation.options.output.path.join(&filename);
    if let Err(e) = compilation
      .output_filesystem
      .set_permissions(&path, FilePermissions::from_mode(0o755))
      .await
    {
      logger.warn(format!("Failed to mark {path} as executable: {e}"));
    }
  }
  Ok(())
}

fn add_inputs(compilation: &mut Compilation, inputs: &Inputs) {
  compilation
    .file_dependencies
    .extend(inputs.files.iter().map(Into::into));
  compilation
    .context_dependencies
    .extend(inputs.directories.iter().map(Into::into));
  compilation
    .missing_dependencies
    .extend(inputs.missing.iter().map(Into::into));
}

impl Plugin for RustNativePlugin {
  fn name(&self) -> &'static str {
    "rspack.RustNativePlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    ctx.compiler_hooks.after_emit.tap(after_emit::new(self));
    Ok(())
  }
}
