use rspack_paths::{InternedPath, InternedPathDashMap, InternedPathSet};

use super::{Analyzer, WatchPattern};
use crate::subscriptions::SubscriptionView;

#[derive(Default)]
/// The `WatcherRootAnalyzer` is an implementation of the `Analyzer` trait that
/// analyzes the root directory of the file system and determines the common root
/// path to be watched.
pub struct WatcherRootAnalyzer {
  path_tree: PathTree,
}

impl Analyzer for WatcherRootAnalyzer {
  fn analyze<'a>(&self, path_accessor: SubscriptionView<'a>) -> Vec<WatchPattern> {
    self.path_tree.update_paths(&path_accessor);
    match self.path_tree.find_common_root(&path_accessor) {
      Some(root) => vec![WatchPattern {
        path: root,
        mode: notify::RecursiveMode::Recursive,
      }],
      None => vec![],
    }
  }
}

#[derive(Debug, Default)]
struct PathTree {
  inner: InternedPathDashMap<TreeNode>,
}

impl PathTree {
  fn find_common_root(&self, view: &SubscriptionView<'_>) -> Option<InternedPath> {
    let (files, _, _) = view.files();
    let (contexts, _, _) = view.directories();
    let (missing, _, _) = view.missing();
    let mut root = self.find_root()?;
    // A context covers its entire subtree, even if all other targets share a child.
    while !contexts.contains(&root) {
      let child = self
        .inner
        .get(&root)
        .expect("connected path tree")
        .only_child();
      let Some(child) = child else {
        break;
      };
      // A file target can be a symlink to a directory. Its parent observes unlink.
      if files.contains(&child) || missing.contains(&child) || !child.is_dir() {
        break;
      }
      root = child;
    }
    Some(root)
  }

  fn update_paths(&self, view: &SubscriptionView<'_>) {
    let sets = [view.files(), view.directories(), view.missing()];
    for (_, added, _) in sets {
      for path in added.iter() {
        self.add_path(&path);
      }
    }
    // A removed target can still be a subscription in another set or the
    // parent of a new target when a symlink becomes a real directory.
    for (_, _, removed) in sets {
      for path in removed.iter() {
        for ancestor in path.ancestors() {
          let ancestor = InternedPath::from(ancestor);
          if sets.iter().any(|(all, _, _)| all.contains(&ancestor)) || !self.remove_path(&ancestor)
          {
            break;
          }
        }
      }
    }
  }

  fn add_path(&self, path: &InternedPath) {
    self.inner.entry(path.clone()).or_default();
    self.add_path_recursive(path);
  }

  fn remove_path(&self, path: &InternedPath) -> bool {
    if self
      .inner
      .remove_if(path, |_, node| node.children.is_empty())
      .is_none()
    {
      return false;
    }
    if let Some(parent) = path.parent().map(InternedPath::from)
      && let Some(mut parent_node) = self.inner.get_mut(&parent)
    {
      parent_node.children.remove(path);
    }
    true
  }

  fn find_root(&self) -> Option<InternedPath> {
    // Start from the current path and find the root recursively
    let path = self.inner.iter().next()?.key().clone();
    Some(self.find_root_recursive(path))
  }

  fn find_root_recursive(&self, path: InternedPath) -> InternedPath {
    // If the path is already a root, return it

    match path.parent() {
      Some(parent) => {
        // If the parent exists in the tree, continue searching up
        if self.inner.get(&InternedPath::from(parent)).is_some() {
          self.find_root_recursive(InternedPath::from(parent))
        } else {
          path
        }
      }
      None => path,
    }
  }

  fn add_path_recursive(&self, path: &InternedPath) {
    let tree = &self.inner;
    if let Some(parent) = path.parent() {
      if let Some(mut node) = tree.get_mut(&InternedPath::from(parent)) {
        node.add_child(path.clone());
        return;
      }
      let mut parent_node = TreeNode::default();
      parent_node.add_child(path.clone());
      tree.insert(InternedPath::from(parent), parent_node);
      self.add_path_recursive(&InternedPath::from(parent))
    }
  }
}

#[derive(Debug, Default)]
struct TreeNode {
  children: InternedPathSet,
}

impl TreeNode {
  fn add_child(&mut self, child: InternedPath) {
    self.children.insert(child);
  }

  fn only_child(&self) -> Option<InternedPath> {
    if self.children.len() == 1 {
      self.children.iter().next().cloned()
    } else {
      None
    }
  }
}

#[cfg(test)]
mod tests {
  use std::time::SystemTime;

  use rspack_paths::{AssertUtf8, InternedPath};

  use super::*;
  use crate::subscriptions::SubscriptionState;

  #[tokio::test]
  async fn test_find_watch_root() {
    let current_dir = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();
    let file_0 = InternedPath::from(current_dir.join("Cargo.toml"));
    let file_1 = InternedPath::from(current_dir.join("src/lib.rs"));
    let dir_0 = InternedPath::from(current_dir.clone());
    let dir_1 = InternedPath::from(current_dir.join("src"));
    let state = SubscriptionState::default();
    let files = (vec![file_0, file_1], vec![]);
    let dirs = (vec![dir_0, dir_1], vec![]);
    let missing = (vec![], vec![]);
    state
      .update_with_start_time(files, dirs, missing, SystemTime::now())
      .await
      .unwrap();

    let analyzer = WatcherRootAnalyzer::default();
    let watch_patterns = analyzer.analyze(state.view());

    assert_eq!(watch_patterns.len(), 1);
    assert_eq!(watch_patterns[0].path, InternedPath::from(current_dir));
    assert_eq!(watch_patterns[0].mode, notify::RecursiveMode::Recursive);
  }

  #[tokio::test]
  async fn test_find_with_missing() {
    let current_dir = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();

    let state = SubscriptionState::default();
    let files = (vec![], vec![]);
    let dirs = (vec![], vec![]);
    let missing = (
      vec![
        current_dir.join("_missing").join("a").into(),
        current_dir.join("_missing").join("b").into(),
        current_dir.join("_missing").join("c.js").into(),
      ],
      vec![],
    );

    state
      .update_with_start_time(files, dirs, missing, SystemTime::now())
      .await
      .unwrap();

    let analyzer = WatcherRootAnalyzer::default();
    let watch_patterns = analyzer.analyze(state.view());

    assert_eq!(watch_patterns.len(), 1);
    assert_eq!(watch_patterns[0].path, InternedPath::from(current_dir));
  }

  #[test]
  fn test_remove_path_detaches_from_parent() {
    let base = std::env::current_dir()
      .expect("Failed to get current directory")
      .assert_utf8();
    let dir = InternedPath::from(base.join("a"));
    let leaf = InternedPath::from(base.join("a").join("b.js"));

    let tree = PathTree::default();
    tree.add_path(&leaf); // builds `a` as an ancestor whose child is `b.js`
    assert!(
      tree
        .inner
        .get(&dir)
        .expect("a present")
        .children
        .contains(&leaf)
    );

    // Removing the leaf must detach it from its PARENT's child set; the old code
    // removed it from its own set (a no-op), leaving a stale child reference.
    tree.remove_path(&leaf);
    assert!(!tree.inner.contains_key(&leaf));
    assert!(
      !tree
        .inner
        .get(&dir)
        .expect("a present")
        .children
        .contains(&leaf),
      "leaf must be detached from its parent's children"
    );
  }

  #[tokio::test]
  async fn test_analyze_cancels_cross_set_migration() {
    // `some-module` migrates missing -> directory on recovery: in the same cycle
    // it appears in both `missing.removed` and `directories.added`. The
    // union-difference must cancel it, so the shared tree neither re-adds nor
    // deletes it — keeping the tree connected so `find_common_root` cannot land
    // on a non-existent orphan root and panic.
    let base = std::env::current_dir().expect("cwd").assert_utf8();
    let sm = InternedPath::from(base.join("__mig__").join("some-module"));
    let sub = |s: &str| InternedPath::from(base.join("__mig__").join("some-module").join(s));

    let state = SubscriptionState::default();
    let analyzer = WatcherRootAnalyzer::default();

    // STEP0: some-module is an unresolved missing dependency.
    state
      .update_with_start_time(
        (vec![], vec![]),
        (vec![], vec![]),
        (vec![sm.clone()], vec![]),
        SystemTime::now(),
      )
      .await
      .unwrap();
    analyzer.analyze(state.view());
    state.reset();

    // STEP1: recover. some-module migrates into `directories`; directory
    // resolution adds some-module/{index.js (file), package.json, index
    // (missing)}; some-module leaves `missing`.
    state
      .update_with_start_time(
        (vec![sub("index.js")], vec![]),
        (vec![sm.clone()], vec![]),
        (vec![sub("package.json"), sub("index")], vec![sm.clone()]),
        SystemTime::now(),
      )
      .await
      .unwrap();

    // Must not panic, and must keep the migrated `some-module` node.
    let patterns = analyzer.analyze(state.view());
    assert_eq!(patterns.len(), 1);
    assert!(
      analyzer.path_tree.inner.contains_key(&sm),
      "migrated some-module must be preserved, not deleted"
    );
  }
}
