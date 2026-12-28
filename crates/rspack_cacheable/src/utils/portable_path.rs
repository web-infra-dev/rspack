use camino::Utf8Path as Path;
use sugar_path::SugarPath;

use crate::{ContextGuard, Result, cacheable, with::AsConverter};

/// A portable path representation that can be serialized and deserialized across different
/// environments with different project roots.
///
/// When serializing with a `project_root`, absolute paths are converted to relative paths.
/// When deserializing, relative paths are resolved back to absolute paths.
///
/// # Example
///
/// ```rust,ignore
/// // Serialize on Linux (project_root = /home/user/project)
/// let path = PathBuf::from("/home/user/project/src/main.rs");
/// // Stored as: "src/main.rs" (relative)
///
/// // Deserialize on Windows (project_root = C:\workspace)
/// // Results in: "C:\workspace\src\main.rs"
/// ```
#[cacheable(crate=crate, hashable)]
pub struct PortablePath {
  path: String,
  /// Whether the path was transformed to relative during serialization
  transformed: bool,
}

impl PortablePath {
  /// Create a portable path. Passing a root enables portable conversion; otherwise the native
  /// path representation is preserved.
  pub fn new(path: &Path, portable_project_root: Option<&Path>) -> Self {
    if path.is_absolute()
      && let Some(portable_project_root) = portable_project_root
    {
      let relative = path
        .as_std_path()
        .relative(portable_project_root.as_std_path());
      let path = if std::path::MAIN_SEPARATOR == '/' {
        relative
          .into_os_string()
          .into_string()
          .expect("expected UTF-8 path")
      } else {
        relative
          .to_slash()
          .expect("expected UTF-8 path")
          .into_owned()
      };
      return Self {
        path,
        transformed: true,
      };
    }

    Self {
      path: if portable_project_root.is_some() {
        path
          .as_std_path()
          .to_slash()
          .expect("expected UTF-8 path")
          .into_owned()
      } else {
        path.as_str().to_owned()
      },
      transformed: false,
    }
  }

  /// Convert back to a path string using the portable project root if the path was transformed.
  pub fn into_path_string(self, portable_project_root: Option<&Path>) -> String {
    if self.transformed
      && let Some(portable_project_root) = portable_project_root
    {
      let absolute =
        if cfg!(unix) && portable_project_root.is_absolute() && Path::new(&self.path).is_relative()
        {
          let joined = [portable_project_root.as_str(), "/", &self.path].concat();
          match joined.normalize() {
            // A borrowed absolute path is already normalized.
            std::borrow::Cow::Borrowed(_) => return joined,
            std::borrow::Cow::Owned(path) => path,
          }
        } else {
          self
            .path
            .absolutize_with(portable_project_root.as_std_path())
            .into_owned()
        };
      return absolute
        .into_os_string()
        .into_string()
        .expect("expected UTF-8 path");
    }
    self.path
  }
}

impl<T> AsConverter<T> for PortablePath
where
  T: From<String> + AsRef<Path>,
{
  fn serialize(data: &T, guard: &ContextGuard) -> Result<Self>
  where
    Self: Sized,
  {
    Ok(Self::new(data.as_ref(), guard.project_root()))
  }

  fn deserialize(self, guard: &ContextGuard) -> Result<T> {
    Ok(T::from(self.into_path_string(guard.project_root())))
  }
}
