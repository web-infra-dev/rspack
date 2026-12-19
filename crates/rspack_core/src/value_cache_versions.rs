use rspack_cacheable::{
  cacheable,
  with::{AsOption, AsPreset},
};
use rspack_intern::Atom;
use rustc_hash::FxHashMap as HashMap;

#[cacheable]
#[derive(Debug, Default, Clone)]
pub struct ValueCacheVersions {
  // Every parsed JS module tracks the key set, even when it reads no definitions.
  #[cacheable(with=AsOption<AsPreset>)]
  pub define_keys_hash: Option<Atom>,
  values: HashMap<String, String>,
}

impl ValueCacheVersions {
  pub fn get(&self, key: &str) -> Option<&String> {
    self.values.get(key)
  }

  pub fn insert(&mut self, key: String, value: String) {
    self.values.insert(key, value);
  }

  pub fn keys(&self) -> impl Iterator<Item = &String> {
    self.values.keys()
  }

  pub fn has_diff(&self, value_dependencies: &Self) -> bool {
    if value_dependencies.define_keys_hash.is_some()
      && value_dependencies.define_keys_hash != self.define_keys_hash
    {
      return true;
    }
    for (key, value) in &value_dependencies.values {
      let Some(current) = self.get(key) else {
        return true;
      };
      if value != current {
        return true;
      }
    }
    false
  }
}
