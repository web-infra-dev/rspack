use std::sync::{Arc, RwLock};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use crate::directory_watcher::DirectoryWatcher;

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
  targets: InternedPathMap<InternedPath>,
}

impl DirectoryLinks {
  pub(crate) fn remove(&mut self, link: &InternedPath) {
    if let Some(old) = self.targets.remove(link) {
      self.index.remove(link, &old);
    }
  }

  pub(crate) fn watch_dirs(&self) -> Vec<InternedPath> {
    self
      .targets
      .values()
      .filter_map(DirectoryWatcher::owner)
      .collect()
  }
}

impl Drop for DirectoryLinks {
  fn drop(&mut self) {
    for (link, target) in &self.targets {
      self.index.remove(link, target);
    }
  }
}

impl DirectoryWatcher {
  /// Both existing and dangling file links supply a target path. Only clear
  /// the alias when the entry no longer points to a tracked path.
  pub(crate) fn update_link(
    &mut self,
    index: &Arc<ContextLinks>,
    link: &InternedPath,
    target: Option<InternedPath>,
  ) {
    let Some(target) = target.filter(|_| self.nested_watching) else {
      if let Some(links) = &mut self.links {
        links.remove(link);
      }
      return;
    };
    let links = self.links.get_or_insert_with(|| {
      Box::new(DirectoryLinks {
        index: Arc::clone(index),
        targets: InternedPathMap::default(),
      })
    });
    if links.targets.get(link) == Some(&target) {
      return;
    }
    links.remove(link);
    links.targets.insert(link.clone(), target.clone());
    index
      .aliases
      .write()
      .expect("write context links")
      .entry(target)
      .or_default()
      .insert(link.clone());
  }
}
