#[derive(Debug, Clone, Copy, Default)]
pub enum SideEffectOption {
  #[default]
  False,
  True,
  Flag,
}

impl From<&str> for SideEffectOption {
  fn from(value: &str) -> Self {
    match value {
      "true" => Self::True,
      "flag" => Self::Flag,
      _ => Self::False,
    }
  }
}

impl SideEffectOption {
  /// Returns `true` if the side effect option is [`True`].
  ///
  /// [`True`]: SideEffectOption::True
  #[must_use]
  pub fn is_true(&self) -> bool {
    matches!(self, Self::True)
  }

  pub fn is_enable(&self) -> bool {
    matches!(self, Self::Flag | Self::True)
  }
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub enum UsedExportsOption {
  #[default]
  False,
  True,
  Global,
}

impl From<&str> for UsedExportsOption {
  fn from(value: &str) -> Self {
    match value {
      "true" => Self::True,
      "global" => Self::Global,
      _ => Self::False,
    }
  }
}

impl UsedExportsOption {
  pub fn is_enable(&self) -> bool {
    matches!(self, Self::Global | Self::True)
  }

  /// Returns `true` if the used exports is [`Global`].
  ///
  /// [`Global`]: UsedExports::Global
  #[must_use]
  pub fn is_global(&self) -> bool {
    matches!(self, Self::Global)
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MangleExportsOption {
  #[default]
  False,
  True,
  Deterministic,
  Size,
}

impl MangleExportsOption {
  pub fn is_enable(&self) -> bool {
    !matches!(self, Self::False)
  }
}

impl From<&str> for MangleExportsOption {
  fn from(value: &str) -> Self {
    match value {
      "true" => Self::True,
      "size" => Self::Size,
      "deterministic" => Self::Deterministic,
      _ => Self::False,
    }
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ModuleIdsOption {
  #[default]
  False,
  Named,
  Natural,
  Deterministic,
  CompactHashed,
  Hashed,
}

impl ModuleIdsOption {
  pub fn is_named(&self) -> bool {
    matches!(self, Self::Named)
  }
}

impl From<&str> for ModuleIdsOption {
  fn from(value: &str) -> Self {
    match value {
      "named" => Self::Named,
      "natural" => Self::Natural,
      "deterministic" => Self::Deterministic,
      "compact-hashed" | "compat-hashed" => Self::CompactHashed,
      "hashed" => Self::Hashed,
      _ => Self::False,
    }
  }
}

// BE CAREFUL:
// Add more fields to this struct should result in adding new fields to options builder.
// `impl From<Optimization> for OptimizationBuilder` should be updated.
#[derive(Debug, Default)]
pub struct Optimization {
  pub side_effects: SideEffectOption,
  pub provided_exports: bool,
  pub used_exports: UsedExportsOption,
  pub inner_graph: bool,
  pub inline_exports: bool,
  pub mangle_exports: MangleExportsOption,
  pub module_ids: ModuleIdsOption,
  pub concatenate_modules: bool,
  pub avoid_entry_iife: bool,
  pub real_content_hash: bool,
}

pub static DEFAULT_DELIMITER: &str = "~";
