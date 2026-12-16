use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::{Chunk, ChunkByUkey, ChunkUkey};

#[derive(Debug, Default)]
pub(crate) enum ChunkFileLookup {
  #[default]
  Cold,
  Scanning(usize),
  Indexed(ChunkFileIndex),
}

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
      update_file(files, filename, new_filename)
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
    let chunk_count = self.inner.len();
    let count_files = match &mut self.file_lookup {
      ChunkFileLookup::Indexed(index) => {
        index.update(&mut self.inner, filename, new_filename);
        return;
      }
      ChunkFileLookup::Scanning(0) => {
        let mut index = ChunkFileIndex::new(&self.inner);
        index.update(&mut self.inner, filename, new_filename);
        self.file_lookup = ChunkFileLookup::Indexed(index);
        return;
      }
      ChunkFileLookup::Scanning(remaining) => {
        *remaining -= 1;
        false
      }
      ChunkFileLookup::Cold => chunk_count > 1,
    };

    let mut file_count = 0;
    for chunk in self.inner.values_mut() {
      if count_files {
        file_count += chunk.files.len() + chunk.auxiliary_files.len();
      }
      update_file(&mut chunk.files, filename, new_filename);
      update_file(&mut chunk.auxiliary_files, filename, new_filename);
    }
    if count_files {
      // Cloning and indexing each filename costs more than probing a chunk's
      // sets. Spend a multiple of that estimated cost on scans before indexing.
      const INDEX_BUILD_COST_FACTOR: usize = 8;
      let scans = INDEX_BUILD_COST_FACTOR.saturating_mul(1 + file_count.div_ceil(chunk_count));
      self.file_lookup = ChunkFileLookup::Scanning(scans - 1);
    }
  }

  pub(crate) fn rename_asset_files(&mut self, renames: &[(String, String)]) {
    if renames.is_empty() {
      return;
    }

    let chunks = self.values_mut();
    // A bundle and its source map can be the only renames among many assets.
    if renames.len() <= 2 {
      for chunk in chunks {
        for (old_name, new_name) in renames {
          update_file(&mut chunk.files, old_name, Some(new_name));
          update_file(&mut chunk.auxiliary_files, old_name, Some(new_name));
        }
      }
      return;
    }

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

fn update_file(files: &mut FxHashSet<String>, filename: &str, new_filename: Option<&str>) -> bool {
  files.remove(filename) && new_filename.is_some_and(|name| files.insert(name.to_owned()))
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
