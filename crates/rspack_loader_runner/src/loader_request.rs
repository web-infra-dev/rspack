use std::fmt;

use rspack_intern::Atom;
use rspack_paths::InternedPath;
use rspack_util::identifier::split_at_query_mark;

/// A resolved loader's identity. Clones share the interned path, name and query.
/// The query includes its leading `?` or `??` and preserves the spelling passed to JS.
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
  /// Split a builtin request once when constructing the loader.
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

  pub fn formatted_len(&self) -> usize {
    self.specifier().len() + self.query().map_or(0, str::len)
  }

  pub fn write_to(&self, out: &mut String) {
    out.push_str(self.specifier());
    if let Some(query) = self.query() {
      out.push_str(query);
    }
  }
}

impl From<&LoaderRequest> for String {
  fn from(request: &LoaderRequest) -> Self {
    let mut output = String::with_capacity(request.formatted_len());
    request.write_to(&mut output);
    output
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
