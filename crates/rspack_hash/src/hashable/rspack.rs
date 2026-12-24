use rspack_collections::Identifier;
use rspack_intern::Atom;
use rspack_paths::InternedPath;
use rspack_util::asset_condition::{AssetCondition, AssetConditions};

use crate::{RspackHash, RspackHasher};

impl RspackHash for InternedPath {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for Atom {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for Identifier {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for AssetCondition {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      AssetCondition::String(value) => {
        "string".hash(state);
        value.hash(state);
      }
      AssetCondition::Regexp(value) => {
        "regexp".hash(state);
        value.source.hash(state);
        value.flags.hash(state);
      }
    }
  }
}

impl RspackHash for AssetConditions {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      AssetConditions::Single(value) => {
        "single".hash(state);
        value.hash(state);
      }
      AssetConditions::Multiple(value) => {
        "multiple".hash(state);
        value.hash(state);
      }
    }
  }
}
