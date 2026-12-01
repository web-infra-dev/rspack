use rspack_paths::InternedPath;

use crate::{WatchPattern, subscriptions::SubscriptionView};

mod directories;
mod root;

/// The `Analyzer` trait defines an interface for analyzing a [`SubscriptionView`]
/// and producing a set of [`WatchPattern`]s to be watched by the file system watcher.
pub(crate) trait Analyzer: Default {
  /// Analyze the given [`SubscriptionView`] and return a list of [`WatchPattern`]s.
  fn analyze<'a>(&self, path_accessor: SubscriptionView<'a>) -> Vec<WatchPattern>;

  fn invalidate_path(&self, _path: &InternedPath) {}

  fn invalidate_all(&self) {}
}

#[cfg(all(
  not(feature = "testing"),
  any(target_os = "macos", target_os = "windows")
))]
pub type RecommendedAnalyzer = root::WatcherRootAnalyzer;

#[cfg(any(
  feature = "testing",
  not(any(target_os = "macos", target_os = "windows"))
))]
pub type RecommendedAnalyzer = directories::WatcherDirectoriesAnalyzer;
