//! A missing DW subscribes to its name in its immediate parent. Mutations of
//! both ends are serialized without holding two directory map guards at once.
use rspack_paths::InternedPath;

use super::WatcherManager;
use crate::directory_watcher::DirectoryWatcher;

impl WatcherManager {
  pub(crate) fn wait_in_parent(&self, dir: &InternedPath) {
    let _links = self.parent_links.lock().expect("parent subscription lock");
    let mut child = dir.clone();
    loop {
      let Some(parent) = DirectoryWatcher::owner(&child) else {
        return;
      };
      let Some(mut dw) = self.directories.get_mut(&child) else {
        return;
      };
      if dw.waiting_for_parent || !dw.has_any_owner() {
        return;
      }
      dw.waiting_for_parent = true;
      drop(dw);
      let mut parent_dw = self.watcher_mut(&parent);
      let parent_present = parent_dw.exists_on_disk;
      parent_dw.waiting_children.insert(child.clone());
      drop(parent_dw);
      if parent_present {
        self.check_parent_subscription(child);
        return;
      }
      child = parent;
    }
  }

  pub(crate) fn check_parent_subscription(&self, child: InternedPath) {
    if let Some(trigger) = self.parent_trigger.get().and_then(|weak| weak.upgrade()) {
      trigger.check_parent_subscription(child);
    }
  }

  pub(crate) fn is_waiting_for_parent(&self, path: &InternedPath) -> bool {
    self
      .directories
      .get(path)
      .is_some_and(|dw| dw.waiting_for_parent)
  }

  pub(crate) fn waiting_children(&self, parent: &InternedPath) -> Vec<InternedPath> {
    self
      .directories
      .get(parent)
      .map_or_else(Vec::new, |dw| dw.waiting_children.iter().cloned().collect())
  }

  pub(crate) fn finish_parent_wait(&self, child: &InternedPath) -> bool {
    let _links = self.parent_links.lock().expect("parent subscription lock");
    let Some(mut dw) = self.directories.get_mut(child) else {
      return false;
    };
    if !std::mem::take(&mut dw.waiting_for_parent) {
      return false;
    }
    dw.mark_exists_on_disk(true);
    drop(dw);
    self.unlink_wait_locked(child);
    true
  }

  pub(super) fn unlink_wait_locked(&self, child: &InternedPath) {
    let mut child = child.clone();
    while let Some(parent) = DirectoryWatcher::owner(&child) {
      let removed = self.directories.remove_if_mut(&parent, |_, dw| {
        dw.waiting_children.remove(&child) && !dw.has_any_owner()
      });
      let Some((_, dw)) = removed else { break };
      self.record_ancestor_dw_remove(&parent);
      if !dw.waiting_for_parent {
        break;
      }
      child = parent;
    }
  }
}
