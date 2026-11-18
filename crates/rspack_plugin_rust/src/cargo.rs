use std::{
  hash::Hasher,
  path::{Path, PathBuf},
  process::Command,
};

use rustc_hash::FxHasher;
use serde::Deserialize;

#[derive(Debug, Clone)]
pub(crate) struct BuildRequest {
  pub cargo: String,
  pub manifest: PathBuf,
  pub bin: Option<String>,
  pub release: bool,
  pub target_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
  Error,
  Warning,
}

#[derive(Debug, Clone)]
pub(crate) struct Message {
  pub level: Level,
  pub text: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Inputs {
  pub files: Vec<PathBuf>,
  pub directories: Vec<PathBuf>,
  pub missing: Vec<PathBuf>,
}

#[derive(Debug, Default)]
pub(crate) struct BuildOutput {
  pub executable: Option<Vec<u8>>,
  pub fingerprint: u64,
  pub inputs: Inputs,
  pub messages: Vec<Message>,
}

#[derive(Deserialize)]
struct Metadata {
  packages: Vec<Package>,
  workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
  source: Option<String>,
  manifest_path: PathBuf,
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum CargoMessage {
  CompilerArtifact {
    manifest_path: PathBuf,
    target: Target,
    executable: Option<PathBuf>,
  },
  CompilerMessage {
    message: RustcMessage,
  },
  BuildFinished {
    success: bool,
  },
  #[serde(other)]
  Other,
}

#[derive(Deserialize)]
struct Target {
  name: String,
  kind: Vec<String>,
}

#[derive(Deserialize)]
struct RustcMessage {
  level: String,
  message: String,
  rendered: Option<String>,
}

pub(crate) fn fingerprint(request: &BuildRequest, files: &[PathBuf]) -> u64 {
  let mut hasher = FxHasher::default();
  hasher.write_u8(request.release as u8);
  hasher.write(request.bin.as_deref().unwrap_or_default().as_bytes());
  for file in files {
    hasher.write(file.as_os_str().as_encoded_bytes());
    match std::fs::read(file) {
      Ok(content) => {
        hasher.write_u8(1);
        hasher.write_usize(content.len());
        hasher.write(&content);
      }
      Err(_) => hasher.write_u8(0),
    }
  }
  hasher.finish()
}

pub(crate) fn build(request: &BuildRequest) -> BuildOutput {
  let mut output = BuildOutput::default();

  if !request.manifest.exists() {
    output.inputs.missing.push(request.manifest.clone());
    output.messages.push(error(format!(
      "Cargo manifest not found: {}",
      request.manifest.display()
    )));
    return output;
  }

  match metadata(request) {
    Ok(metadata) => {
      for package in metadata.packages {
        if package.source.is_some() {
          continue;
        }
        if let Some(src) = package.manifest_path.parent().map(|dir| dir.join("src"))
          && src.is_dir()
        {
          output.inputs.directories.push(src);
        }
        output.inputs.files.push(package.manifest_path);
      }
      let lock = metadata.workspace_root.join("Cargo.lock");
      if lock.exists() {
        output.inputs.files.push(lock);
      } else {
        output.inputs.missing.push(lock);
      }
    }
    Err(message) => {
      output.inputs.files.push(request.manifest.clone());
      output.messages.push(error(message));
      return output;
    }
  }

  let mut command = Command::new(&request.cargo);
  command
    .arg("build")
    .arg("--manifest-path")
    .arg(&request.manifest)
    .arg("--message-format=json");
  if request.release {
    command.arg("--release");
  }
  if let Some(bin) = &request.bin {
    command.arg("--bin").arg(bin);
  }
  if let Some(target_dir) = &request.target_dir {
    command.arg("--target-dir").arg(target_dir);
  }

  let report = match command.output() {
    Ok(report) => report,
    Err(e) => {
      output
        .messages
        .push(error(format!("Failed to run `{}`: {e}", request.cargo)));
      return output;
    }
  };

  let manifest = canonical(&request.manifest);
  let mut candidates: Vec<(String, PathBuf)> = Vec::new();
  let mut success = report.status.success();
  for line in String::from_utf8_lossy(&report.stdout).lines() {
    let Ok(message) = serde_json::from_str::<CargoMessage>(line) else {
      continue;
    };
    match message {
      CargoMessage::CompilerArtifact {
        manifest_path,
        target,
        executable: Some(executable),
      } if target.kind.iter().any(|kind| kind == "bin")
        && canonical(&manifest_path) == manifest =>
      {
        candidates.retain(|(name, _)| name != &target.name);
        candidates.push((target.name, executable));
      }
      CargoMessage::CompilerMessage { message } => {
        if let Some(message) = rustc_message(message) {
          output.messages.push(message);
        }
      }
      CargoMessage::BuildFinished { success: finished } => success = success && finished,
      _ => {}
    }
  }

  if !success {
    if !output.messages.iter().any(|m| m.level == Level::Error) {
      output.messages.push(error(
        String::from_utf8_lossy(&report.stderr).trim().to_string(),
      ));
    }
    return output;
  }

  let executable = match candidates.as_slice() {
    [(_, executable)] => executable,
    [] => {
      output.messages.push(error(format!(
        "No binary target was built from {}",
        request.manifest.display()
      )));
      return output;
    }
    many => {
      let names = many
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
      output.messages.push(error(format!(
        "{} has several binary targets ({names}); set `bin` to choose one",
        request.manifest.display()
      )));
      return output;
    }
  };

  match std::fs::read_to_string(dep_info_path(executable)) {
    Ok(dep_info) => output.inputs.files.extend(parse_dep_info(&dep_info)),
    Err(e) => output.messages.push(Message {
      level: Level::Warning,
      text: format!(
        "Could not read dep-info for {}: {e}. Source edits may not trigger a rebuild.",
        executable.display()
      ),
    }),
  }
  output.inputs.files.sort();
  output.inputs.files.dedup();

  // Fingerprint before reading the executable so an edit made while cargo ran is not
  // attributed to this build.
  output.fingerprint = fingerprint(request, &output.inputs.files);

  match std::fs::read(executable) {
    Ok(bytes) => output.executable = Some(bytes),
    Err(e) => output.messages.push(error(format!(
      "Failed to read {}: {e}",
      executable.display()
    ))),
  }

  output
}

fn metadata(request: &BuildRequest) -> Result<Metadata, String> {
  let report = Command::new(&request.cargo)
    .arg("metadata")
    .arg("--format-version=1")
    .arg("--manifest-path")
    .arg(&request.manifest)
    .output()
    .map_err(|e| format!("Failed to run `{}`: {e}", request.cargo))?;
  if !report.status.success() {
    return Err(String::from_utf8_lossy(&report.stderr).trim().to_string());
  }
  serde_json::from_slice(&report.stdout)
    .map_err(|e| format!("Failed to parse `cargo metadata` output: {e}"))
}

fn rustc_message(message: RustcMessage) -> Option<Message> {
  let level = if message.level.starts_with("error") {
    Level::Error
  } else if message.level == "warning" {
    Level::Warning
  } else {
    return None;
  };
  if message.message.starts_with("aborting due to") || message.message.ends_with(" emitted") {
    return None;
  }
  Some(Message {
    level,
    text: message.rendered.unwrap_or(message.message),
  })
}

fn error(text: String) -> Message {
  Message {
    level: Level::Error,
    text,
  }
}

fn canonical(path: &Path) -> PathBuf {
  std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn dep_info_path(executable: &Path) -> PathBuf {
  if executable.extension().is_some_and(|ext| ext == "exe") {
    return executable.with_extension("d");
  }
  let mut path = executable.as_os_str().to_os_string();
  path.push(".d");
  PathBuf::from(path)
}

fn parse_dep_info(dep_info: &str) -> Vec<PathBuf> {
  let Some(line) = dep_info.lines().find(|line| !line.trim().is_empty()) else {
    return Vec::new();
  };
  let Some((_, inputs)) = line.split_once(": ") else {
    return Vec::new();
  };

  let mut files = Vec::new();
  let mut current = String::new();
  let mut chars = inputs.chars().peekable();
  while let Some(c) = chars.next() {
    match c {
      '\\' if chars.peek() == Some(&' ') => {
        chars.next();
        current.push(' ');
      }
      c if c.is_whitespace() => {
        if !current.is_empty() {
          files.push(PathBuf::from(std::mem::take(&mut current)));
        }
      }
      c => current.push(c),
    }
  }
  if !current.is_empty() {
    files.push(PathBuf::from(current));
  }
  files
}
