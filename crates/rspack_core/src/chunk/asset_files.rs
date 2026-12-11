use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::{Chunk, ChunkByUkey, ChunkUkey};

#[derive(Debug)]
struct ChunkFileOwner {
  chunk: ChunkUkey,
  auxiliary: bool,
}

#[derive(Debug, Default)]
pub(crate) struct ChunkFileIndex {
  by_filename: FxHashMap<String, SmallVec<[ChunkFileOwner; 1]>>,
}

impl ChunkFileIndex {
  fn new(chunks: &FxHashMap<ChunkUkey, Chunk>) -> Self {
    let mut index = Self::default();
    for (&chunk_key, chunk) in chunks {
      for (files, auxiliary) in [(chunk.files(), false), (chunk.auxiliary_files(), true)] {
        for filename in files {
          index
            .by_filename
            .entry(filename.clone())
            .or_default()
            .push(ChunkFileOwner {
              chunk: chunk_key,
              auxiliary,
            });
        }
      }
    }
    index
  }

  fn update(
    &mut self,
    chunks: &mut FxHashMap<ChunkUkey, Chunk>,
    filename: &str,
    new_filename: Option<&str>,
  ) {
    let Some(mut owners) = self.by_filename.remove(filename) else {
      return;
    };
    owners.retain(|owner| {
      let chunk = chunks
        .get_mut(&owner.chunk)
        .expect("indexed chunk should exist");
      let files = if owner.auxiliary {
        &mut chunk.auxiliary_files
      } else {
        &mut chunk.files
      };
      files.remove(filename) && new_filename.is_some_and(|name| files.insert(name.to_owned()))
    });

    if let Some(name) = new_filename
      && !owners.is_empty()
    {
      if let Some(target) = self.by_filename.get_mut(name) {
        target.extend(owners);
      } else {
        self.by_filename.insert(name.to_owned(), owners);
      }
    }
  }
}

impl ChunkByUkey {
  pub(crate) fn update_asset_file(&mut self, filename: &str, new_filename: Option<&str>) {
    self
      .file_index
      .get_or_insert_with(|| ChunkFileIndex::new(&self.inner))
      .update(&mut self.inner, filename, new_filename);
  }

  pub(crate) fn rename_asset_files(&mut self, renames: &[(String, String)]) {
    if renames.is_empty() {
      return;
    }

    let chunks = self.values_mut();
    let mut final_names = FxHashMap::with_capacity_and_hasher(renames.len(), Default::default());
    // Compose the renames in reverse so each original filename reaches the same
    // destination as when applying every rename in order.
    for (old_name, new_name) in renames.iter().rev() {
      let new_name = new_name.as_str();
      let final_name = final_names.get(new_name).copied().unwrap_or(new_name);
      final_names.insert(old_name.as_str(), final_name);
    }
    for chunk in chunks {
      apply_renames(&mut chunk.files, &final_names);
      apply_renames(&mut chunk.auxiliary_files, &final_names);
    }
  }
}

fn apply_renames(files: &mut FxHashSet<String>, final_names: &FxHashMap<&str, &str>) {
  let mut replacements = SmallVec::<[&str; 4]>::new();
  files.retain(|name| {
    if let Some(&target) = final_names.get(name.as_str())
      && name != target
    {
      replacements.push(target);
      false
    } else {
      true
    }
  });
  files.extend(replacements.into_iter().map(str::to_owned));
}
