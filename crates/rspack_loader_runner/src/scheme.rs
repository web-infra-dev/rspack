use std::fmt;

use rspack_cacheable::cacheable;

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scheme {
  None,
  Data,
  File,
  Http,
  Https,
  Custom(String),
}

impl Scheme {
  pub fn is_file(&self) -> bool {
    matches!(self, Self::File)
  }

  pub fn is_data(&self) -> bool {
    matches!(self, Self::Data)
  }

  pub fn is_none(&self) -> bool {
    matches!(self, Self::None)
  }

  pub fn is_http(&self) -> bool {
    matches!(self, Self::Http)
  }

  pub fn is_https(&self) -> bool {
    matches!(self, Self::Https)
  }

  pub fn as_str(&self) -> &str {
    match self {
      Self::None => "",
      Self::Data => "data",
      Self::File => "file",
      Self::Http => "http",
      Self::Https => "https",
      Self::Custom(value) => value,
    }
  }
}

impl From<&str> for Scheme {
  fn from(value: &str) -> Self {
    if value.is_empty() || value.eq_ignore_ascii_case("builtin") {
      Self::None
    } else if value.eq_ignore_ascii_case("data") {
      Self::Data
    } else if value.eq_ignore_ascii_case("file") {
      Self::File
    } else if value.eq_ignore_ascii_case("http") {
      Self::Http
    } else if value.eq_ignore_ascii_case("https") {
      Self::Https
    } else {
      Self::Custom(value.to_owned())
    }
  }
}

impl fmt::Display for Scheme {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

pub fn get_scheme(specifier: &str) -> Scheme {
  let [first, rest @ ..] = specifier.as_bytes() else {
    return Scheme::None;
  };
  if !first.is_ascii_alphabetic() {
    return Scheme::None;
  }

  // A single letter before ':' can be a Windows drive.
  if let [b':', tail @ ..] = rest {
    return match tail.first() {
      None | Some(b'/' | b'\\' | b'?' | b'#') => Scheme::None,
      Some(_) => Scheme::from(&specifier[..1]),
    };
  }

  let Some(end) = memchr::memchr(b':', rest) else {
    return Scheme::None;
  };
  if !rest[..end]
    .iter()
    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-'))
  {
    return Scheme::None;
  }
  Scheme::from(&specifier[..end + 1])
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn none_for_windows_path() {
    assert_eq!(get_scheme("D:\\a\\rspack\\index.js"), Scheme::None);
  }

  #[test]
  fn data_for_data_uri() {
    assert_eq!(get_scheme("data:text/javascript"), Scheme::Data);
  }

  #[test]
  fn http_for_http_url() {
    assert_eq!(get_scheme("http://localhost"), Scheme::Http);
    assert_eq!(get_scheme("https://localhost"), Scheme::Https);
  }

  #[test]
  fn file_for_file_url() {
    assert_eq!(get_scheme("file:/a.js"), Scheme::File);
  }

  #[test]
  fn custom_for_custom_url() {
    assert_eq!(
      get_scheme("native:/Users/a.js"),
      Scheme::Custom("native".to_owned())
    );
  }
}
