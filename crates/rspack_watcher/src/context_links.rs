use std::{
  sync::{Arc, RwLock},
  time::SystemTime,
};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use crate::{directory_watcher::DirectoryWatcher, time::FileRecord};

#[derive(PartialEq, Eq)]
pub(crate) enum FileLink {
  Resolved(InternedPath),
  // Keep the target identity for retargets without subscribing to it.
  Ignored(InternedPath),
}

impl FileLink {
  pub(crate) fn watched_target(&self) -> Option<&InternedPath> {
    match self {
      Self::Resolved(path) => Some(path),
      Self::Ignored(_) => None,
    }
  }
}

#[derive(Default)]
pub(crate) struct ContextLinks {
  aliases: RwLock<InternedPathMap<InternedPathSet>>,
}

impl ContextLinks {
  pub(crate) fn watched_target(&self, path: &rspack_paths::Utf8Path) -> Option<InternedPath> {
    let aliases = self.aliases.read().expect("read context links");
    if aliases.is_empty() {
      return None;
    }
    let target = InternedPath::from(path);
    aliases.contains_key(&target).then_some(target)
  }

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

pub(crate) struct LinkSubscription {
  target: FileLink,
  missing: bool,
}

// A directory owns its outgoing links. Dropping its snapshot also removes
// just those aliases from the shared target index.
pub(crate) struct DirectoryLinks {
  index: Arc<ContextLinks>,
  targets: InternedPathMap<LinkSubscription>,
}

impl DirectoryLinks {
  pub(crate) fn remove(&mut self, link: &InternedPath) -> Option<LinkSubscription> {
    let old = self.targets.remove(link)?;
    if let Some(target) = old.target.watched_target() {
      self.index.remove(link, target);
    }
    Some(old)
  }

  pub(crate) fn watch_dirs(&self) -> Vec<InternedPath> {
    self
      .targets
      .values()
      .filter_map(|sub| sub.target.watched_target())
      .filter_map(DirectoryWatcher::owner)
      .collect()
  }
}

impl Drop for DirectoryLinks {
  fn drop(&mut self) {
    for (link, sub) in &self.targets {
      if let Some(path) = sub.target.watched_target() {
        self.index.remove(link, path);
      }
    }
  }
}

impl DirectoryWatcher {
  // Target events invalidate the intact link without re-resolving it. Only
  // observing the link itself can replace or close its subscription.
  pub(crate) fn record_target_event(
    &mut self,
    link: &InternedPath,
    mtime: Option<SystemTime>,
  ) -> bool {
    let Some(sub) = self
      .links
      .as_mut()
      .and_then(|links| links.targets.get_mut(link))
    else {
      return false;
    };
    if sub.target.watched_target().is_none() {
      return false;
    }
    let missing = mtime.is_none();
    if missing != sub.missing {
      let Some(time) = mtime.or_else(|| self.files.get(link)?.time.map(|time| time.mtime)) else {
        return false;
      };
      sub.missing = missing;
      self.record_reported_present(link, time, false);
    } else if !mtime.is_some_and(|time| self.set_file_time(link, time, false, false)) {
      return false;
    }
    self.scan_mut().record_live_update(link);
    true
  }

  pub(crate) fn update_link(
    &mut self,
    index: &Arc<ContextLinks>,
    link: &InternedPath,
    is_symlink: bool,
    target: Option<FileLink>,
  ) {
    let target = target.filter(|_| self.nested_watching);
    if self.replace_link(index, link, is_symlink, target) {
      // A rescan can see target loss before the target watcher does,
      // even though the link's own mtime has not changed.
      self.clear_file(link, FileRecord::clear_present);
    }
  }

  fn replace_link(
    &mut self,
    index: &Arc<ContextLinks>,
    link: &InternedPath,
    is_symlink: bool,
    target: Option<FileLink>,
  ) -> bool {
    let removed = if let Some(links) = &mut self.links {
      if let Some(target) = &target
        && let Some(previous) = links.targets.get_mut(link)
        && *target == previous.target
      {
        return std::mem::take(&mut previous.missing);
      }
      links.remove(link)
    } else {
      None
    };
    let Some(target) = target else {
      // A missing target was already reported, but replacing the link itself
      // must invalidate the entry even if the replacement has the same mtime.
      return removed.is_some_and(|old| !is_symlink || !old.missing);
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
    links.targets.insert(
      link.clone(),
      LinkSubscription {
        target,
        missing: false,
      },
    );
    true
  }
}
