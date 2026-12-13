use crate::{
  CacheOptions, Context, Experiments, Mode, ModuleOptions, NodeOption, Optimization, OutputOptions,
  Resolve, SnapshotOptions, StatsOptions, incremental::IncrementalOptions,
};

#[derive(Debug)]
pub struct CompilerOptions {
  pub devtool: Option<DevtoolOptions>,
  pub name: Option<String>,
  pub context: Context,
  pub output: OutputOptions,
  pub mode: Mode,
  pub resolve: Resolve,
  pub resolve_loader: Resolve,
  pub module: ModuleOptions,
  pub stats: StatsOptions,
  pub cache: CacheOptions,
  pub snapshot: SnapshotOptions,
  pub experiments: Experiments,
  pub incremental: IncrementalOptions,
  pub node: Option<NodeOption>,
  pub optimization: Optimization,
  pub amd: Option<String>,
  pub bail: bool,
}

#[derive(Debug)]
pub enum DevtoolOptions {
  String(String),
  Array(Vec<DevtoolEntry>),
}

#[derive(Debug)]
pub enum DevtoolEntry {
  JavaScript(Option<String>),
  Css(Option<String>),
  All(Option<String>),
}

impl CompilerOptions {
  pub fn css_devtool(&self) -> Option<&str> {
    match self.devtool.as_ref()? {
      DevtoolOptions::String(value) => Some(value),
      DevtoolOptions::Array(entries) => {
        for entry in entries.iter().rev() {
          if let DevtoolEntry::Css(value) | DevtoolEntry::All(value) = entry {
            let value = value.as_deref();
            if !value.is_some_and(|mode| mode == "eval" || mode.starts_with("eval-")) {
              return value;
            }
          }
        }
        None
      }
    }
  }
}
