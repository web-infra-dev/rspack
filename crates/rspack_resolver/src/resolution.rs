use std::{fmt, sync::Arc};

use camino::{Utf8Path as Path, Utf8PathBuf as PathBuf};

use crate::package_json::PackageJson;

/// The final path resolution with optional `?query` and `#fragment`
#[derive(Clone)]
pub struct Resolution {
  pub(crate) path: PathBuf,
  pub(crate) size_hint: Option<std::num::NonZeroU32>,

  /// path query `?query`, contains `?`.
  pub(crate) query: Option<String>,

  /// path fragment `#query`, contains `#`.
  pub(crate) fragment: Option<String>,

  pub(crate) package_json: Option<Arc<PackageJson>>,
}

impl fmt::Debug for Resolution {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("Resolution")
      .field("path", &self.path)
      .field("query", &self.query)
      .field("fragment", &self.fragment)
      .field("package_json", &self.package_json.as_ref().map(|p| &p.path))
      .finish()
  }
}

impl PartialEq for Resolution {
  fn eq(&self, other: &Self) -> bool {
    self.path == other.path && self.query == other.query && self.fragment == other.fragment
  }
}
impl Eq for Resolution {}

impl Resolution {
  /// A previously observed size for sizing reads, never a limit on the file contents.
  pub fn file_size_hint(&self) -> Option<std::num::NonZeroU32> {
    self.size_hint
  }

  /// Returns the path without query and fragment
  pub fn path(&self) -> &Path {
    &self.path
  }

  /// Returns the path without query and fragment
  pub fn into_path_buf(self) -> PathBuf {
    self.path
  }

  /// Consume the resolved path and its suffix without copying their contents.
  pub fn into_path_query_fragment(self) -> (PathBuf, Option<String>, Option<String>) {
    (self.path, self.query, self.fragment)
  }

  /// Returns the path query `?query`, contains the leading `?`
  pub fn query(&self) -> Option<&str> {
    self.query.as_deref()
  }

  /// Returns the path fragment `#fragment`, contains the leading `#`
  pub fn fragment(&self) -> Option<&str> {
    self.fragment.as_deref()
  }

  /// Returns serialized package_json
  pub fn package_json(&self) -> Option<&Arc<PackageJson>> {
    self.package_json.as_ref()
  }

  /// Returns the full path with query and fragment
  pub fn full_path(&self) -> PathBuf {
    let mut path = self.path.clone().into_string();
    if let Some(query) = &self.query {
      path.push_str(query);
    }
    if let Some(fragment) = &self.fragment {
      path.push_str(fragment);
    }
    PathBuf::from(path)
  }
}

#[tokio::test]
async fn test() {
  let resolution = Resolution {
    size_hint: None,
    path: "foo".into(),
    query: Some("?query".to_string()),
    fragment: Some("#fragment".to_string()),
    package_json: None,
  };
  assert_eq!(resolution.path(), Path::new("foo"));
  assert_eq!(resolution.query(), Some("?query"));
  assert_eq!(resolution.fragment(), Some("#fragment"));
  assert_eq!(resolution.full_path(), PathBuf::from("foo?query#fragment"));
  assert_eq!(resolution.into_path_buf(), PathBuf::from("foo"));
}
