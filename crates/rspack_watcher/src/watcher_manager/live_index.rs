use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use super::WatcherManager;
use crate::directory_watcher::DirectoryWatcher;

/// A path can connect live descendants even when it has no watcher of its own.
#[derive(Default)]
pub(super) struct LiveDwIndex {
  live: InternedPathSet,
  children: InternedPathMap<InternedPathSet>,
}

impl LiveDwIndex {
  fn mark_live(&mut self, dir: &InternedPath) {
    if !self.live.insert(dir.clone()) || self.children.contains_key(dir) {
      return;
    }
    let mut child = dir.clone();
    while let Some(parent) = DirectoryWatcher::owner(&child) {
      let siblings = self.children.entry(parent.clone()).or_default();
      siblings.insert(child);
      if siblings.len() > 1 || self.live.contains(&parent) {
        break;
      }
      child = parent;
    }
  }

  fn unlink(&mut self, dir: &InternedPath) {
    let mut child = dir.clone();
    while let Some(parent) = DirectoryWatcher::owner(&child) {
      let siblings = self.children.get_mut(&parent).expect("linked live subtree");
      siblings.remove(&child);
      if !siblings.is_empty() {
        break;
      }
      self.children.remove(&parent);
      if self.live.contains(&parent) {
        break;
      }
      child = parent;
    }
  }

  fn remove_dw(&mut self, dir: &InternedPath) {
    if self.live.remove(dir) && !self.children.contains_key(dir) {
      self.unlink(dir);
    }
  }

  fn has_live_subtree(&self, root: &InternedPath) -> bool {
    self.live.contains(root) || self.children.contains_key(root)
  }

  fn take_subtree(&mut self, root: &InternedPath) -> Vec<InternedPath> {
    if !self.has_live_subtree(root) {
      return Vec::new();
    }
    self.unlink(root);
    let mut stack = vec![root.clone()];
    let mut dirs = Vec::new();
    while let Some(dir) = stack.pop() {
      if let Some(children) = self.children.remove(&dir) {
        stack.extend(children);
      }
      if self.live.remove(&dir) {
        dirs.push(dir);
      }
    }
    dirs
  }
}

impl WatcherManager {
  // Publish under the watcher write guard. The index never acquires a watcher guard.
  pub(crate) fn mark_dw_live(&self, dw: &DirectoryWatcher) {
    if !self
      .live_index
      .read()
      .expect("live index poisoned")
      .live
      .contains(&dw.path)
    {
      self
        .live_index
        .write()
        .expect("live index poisoned")
        .mark_live(&dw.path);
    }
  }

  pub(crate) fn remove_live_dw(&self, dir: &InternedPath) {
    self
      .live_index
      .write()
      .expect("live index poisoned")
      .remove_dw(dir);
  }

  pub(crate) fn has_live_subtree(&self, root: &InternedPath) -> bool {
    self
      .live_index
      .read()
      .expect("live index poisoned")
      .has_live_subtree(root)
  }

  pub(crate) fn take_live_subtree(&self, root: &InternedPath) -> Vec<InternedPath> {
    self
      .live_index
      .write()
      .expect("live index poisoned")
      .take_subtree(root)
  }
}
