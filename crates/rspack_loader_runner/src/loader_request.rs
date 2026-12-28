use std::fmt;

use rspack_intern::Atom;
use rspack_paths::InternedPath;
use rspack_util::identifier::split_at_query_mark;

/// A resolved loader request, with the original `?` or `??` prefix on the query.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LoaderRequest {
  File {
    path: InternedPath,
    query: Option<Atom>,
  },
  Builtin {
    name: Atom,
    query: Option<Atom>,
  },
}

impl LoaderRequest {
  pub fn builtin(request: &str) -> Self {
    let (name, query) = split_at_query_mark(request);
    Self::Builtin {
      name: name.into(),
      query: query.map(Into::into),
    }
  }

  pub fn specifier(&self) -> &str {
    match self {
      Self::File { path, .. } => path.as_str(),
      Self::Builtin { name, .. } => name.as_str(),
    }
  }

  pub fn query(&self) -> Option<&str> {
    match self {
      Self::File { query, .. } | Self::Builtin { query, .. } => query.as_deref(),
    }
  }

  /// Length of the full request in bytes, including the query.
  pub fn len(&self) -> usize {
    self.specifier().len() + self.query().map_or(0, str::len)
  }

  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }
}

impl fmt::Display for LoaderRequest {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.specifier())?;
    if let Some(query) = self.query() {
      f.write_str(query)?;
    }
    Ok(())
  }
}
