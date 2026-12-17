use rspack_paths::InternedPath;

use crate::{WatchPattern, subscriptions::SubscriptionView};

#[cfg(any(
  test,
  feature = "testing",
  not(any(target_os = "macos", target_os = "windows"))
))]
mod directories;
#[cfg(feature = "testing")]
pub(crate) use directories::WatcherDirectoriesAnalyzer;

#[cfg(any(
  test,
  target_os = "macos",
  all(target_os = "windows", not(feature = "testing"))
))]
mod root;

/// The `Analyzer` trait defines an interface for analyzing a [`SubscriptionView`]
/// and producing a set of [`WatchPattern`]s to be watched by the file system watcher.
pub(crate) trait Analyzer: Default + Send + Sync + 'static {
  /// Analyze the given [`SubscriptionView`] and return a list of [`WatchPattern`]s.
  ///
  /// # Arguments
  /// * `path_accessor` - A reference to a [`SubscriptionView`] that provides access to the current state of paths, directories, and missing paths.
  ///
  /// # Returns
  /// A vector of [`WatchPattern`]s representing the paths and their watch modes.
  fn analyze<'a>(&self, path_accessor: SubscriptionView<'a>) -> Vec<WatchPattern>;

  fn invalidate_path(&self, _path: &InternedPath) {}

  fn invalidate_all(&self) {}
}

#[cfg(any(
  target_os = "macos",
  all(target_os = "windows", not(feature = "testing"))
))]
pub type RecommendedAnalyzer = root::WatcherRootAnalyzer;

#[cfg(all(
  not(target_os = "macos"),
  any(feature = "testing", not(target_os = "windows"))
))]
pub type RecommendedAnalyzer = directories::WatcherDirectoriesAnalyzer;
