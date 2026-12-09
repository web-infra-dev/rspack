use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub enum Mode {
  Development,
  Production,
  None,
}

impl Mode {
  pub fn is_development(&self) -> bool {
    matches!(self, Mode::Development)
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      Self::Development => "development",
      Self::Production => "production",
      Self::None => "none",
    }
  }
}

impl fmt::Display for Mode {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

impl<T: AsRef<str>> From<T> for Mode {
  fn from(value: T) -> Self {
    match value.as_ref() {
      "none" => Self::None,
      "development" => Self::Development,
      _ => Self::Production,
    }
  }
}
