use std::sync::{Arc, RwLock};

use rspack_paths::{InternedPath, InternedPathSet, Utf8Path, Utf8PathBuf};
use rspack_util::fx_hash::FxHashMap;

use crate::directory_watcher::DirectoryWatcher;

#[derive(Default)]
pub(crate) struct DirectoryLinkIndex {
  aliases: RwLock<FxHashMap<Utf8PathBuf, InternedPathSet>>,
}

// The scan owns the mapping. Dropping a directory stops event delivery even
// before the next watch cycle has a chance to shrink the native watch.
pub(crate) struct DirectoryLink {
  index: Arc<DirectoryLinkIndex>,
  logical: InternedPath,
  target: InternedPath,
}

impl Drop for DirectoryLink {
  fn drop(&mut self) {
    let mut aliases = self.index.aliases.write().expect("write directory links");
    if let Some(paths) = aliases.get_mut(self.target.as_path()) {
      paths.remove(&self.logical);
      if paths.is_empty() {
        aliases.remove(self.target.as_path());
      }
    }
  }
}

impl DirectoryWatcher {
  pub(crate) fn set_directory_link(
    &mut self,
    index: &Arc<DirectoryLinkIndex>,
    target: Option<Utf8PathBuf>,
  ) {
    if self
      .directory_link
      .as_ref()
      .map(|link| link.target.as_path())
      == target.as_deref()
    {
      return;
    }
    self.directory_link = target.map(|target| {
      let link = Box::new(DirectoryLink {
        index: Arc::clone(index),
        logical: self.path.clone(),
        target: InternedPath::from(&target),
      });
      index
        .aliases
        .write()
        .expect("write directory links")
        .entry(target)
        .or_default()
        .insert(self.path.clone());
      link
    });
  }
}

impl DirectoryLinkIndex {
  pub(crate) fn roots(&self) -> InternedPathSet {
    let aliases = self.aliases.read().expect("read directory links");
    common_roots(aliases.keys().map(Utf8PathBuf::as_path))
  }

  pub(crate) fn logical_paths(&self, path: &Utf8Path) -> Vec<InternedPath> {
    let aliases = self.aliases.read().expect("read directory links");
    let mut paths = Vec::new();
    for target in path.ancestors() {
      if let Some(links) = aliases.get(target) {
        let suffix = path.strip_prefix(target).expect("ancestor of event path");
        for link in links {
          paths.push(if suffix.as_str().is_empty() {
            link.clone()
          } else {
            InternedPath::from(link.join(suffix))
          });
        }
      }
    }
    paths
  }
}

// Group by the first directory below each volume root to avoid watching
// an entire filesystem when targets share only the volume.
fn common_roots<'a>(targets: impl Iterator<Item = &'a Utf8Path>) -> InternedPathSet {
  let mut groups = FxHashMap::default();
  for target in targets {
    let top = target
      .ancestors()
      .find(|p| p.parent().is_none_or(|parent| parent.parent().is_none()))
      .expect("absolute directory target");
    let root = groups.entry(top).or_insert(target);
    while !target.starts_with(*root) {
      *root = root.parent().expect("shared top-level directory");
    }
  }
  groups.into_values().map(InternedPath::from).collect()
}
