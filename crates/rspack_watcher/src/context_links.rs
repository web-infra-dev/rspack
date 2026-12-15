use std::sync::{Arc, RwLock};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use crate::directory_watcher::DirectoryWatcher;

pub(crate) enum FileLink {
  Resolved(InternedPath),
  // Keep the target identity for retargets without subscribing to it.
  Ignored(InternedPath),
  // A failed realpath can preserve an existing subscription, never create one.
  Dangling(InternedPath),
}

impl FileLink {
  fn preserves(&self, previous: &Self) -> bool {
    match (self, previous) {
      (Self::Resolved(path) | Self::Dangling(path), Self::Resolved(old))
      | (Self::Ignored(path) | Self::Dangling(path), Self::Ignored(old)) => path == old,
      _ => false,
    }
  }

  pub(crate) fn watched_target(&self) -> Option<&InternedPath> {
    match self {
      Self::Resolved(path) => Some(path),
      Self::Ignored(_) | Self::Dangling(_) => None,
    }
  }
}

#[derive(Default)]
pub(crate) struct ContextLinks {
  aliases: RwLock<InternedPathMap<InternedPathSet>>,
}

impl ContextLinks {
  pub(crate) fn aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    let index = self.aliases.read().expect("read context links");
    index
      .get(target)
      .map_or_else(Vec::new, |links| links.iter().cloned().collect())
  }

  pub(crate) fn watch_dirs(&self) -> InternedPathSet {
    self
      .aliases
      .read()
      .expect("read context links")
      .keys()
      .filter_map(DirectoryWatcher::owner)
      .collect()
  }

  fn remove(&self, link: &InternedPath, target: &InternedPath) {
    let mut index = self.aliases.write().expect("write context links");
    if let Some(links) = index.get_mut(target) {
      links.remove(link);
      if links.is_empty() {
        index.remove(target);
      }
    }
  }
}

// A directory owns its outgoing links. Dropping its snapshot also removes
// just those aliases from the shared target index.
pub(crate) struct DirectoryLinks {
  index: Arc<ContextLinks>,
  targets: InternedPathMap<FileLink>,
}

impl DirectoryLinks {
  pub(crate) fn remove(&mut self, link: &InternedPath) -> bool {
    let Some(old) = self.targets.remove(link) else {
      return false;
    };
    if let Some(target) = old.watched_target() {
      self.index.remove(link, target);
    }
    true
  }

  pub(crate) fn watch_dirs(&self) -> Vec<InternedPath> {
    self
      .targets
      .values()
      .filter_map(FileLink::watched_target)
      .filter_map(DirectoryWatcher::owner)
      .collect()
  }
}

impl Drop for DirectoryLinks {
  fn drop(&mut self) {
    for (link, target) in &self.targets {
      if let Some(path) = target.watched_target() {
        self.index.remove(link, path);
      }
    }
  }
}

impl DirectoryWatcher {
  /// Returns whether the file link changed, including retargets between ignored files.
  pub(crate) fn update_link(
    &mut self,
    index: &Arc<ContextLinks>,
    link: &InternedPath,
    target: Option<FileLink>,
  ) -> bool {
    let target = target.filter(|_| self.nested_watching);
    let removed = if let Some(links) = &mut self.links {
      if let Some(target) = &target
        && let Some(previous) = links.targets.get(link)
        && target.preserves(previous)
      {
        return false;
      }
      links.remove(link)
    } else {
      false
    };
    let Some(target @ (FileLink::Resolved(_) | FileLink::Ignored(_))) = target else {
      return removed;
    };
    let links = self.links.get_or_insert_with(|| {
      Box::new(DirectoryLinks {
        index: Arc::clone(index),
        targets: InternedPathMap::default(),
      })
    });
    if let Some(path) = target.watched_target() {
      index
        .aliases
        .write()
        .expect("write context links")
        .entry(path.clone())
        .or_default()
        .insert(link.clone());
    }
    links.targets.insert(link.clone(), target);
    true
  }
}
