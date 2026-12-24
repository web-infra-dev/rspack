use std::borrow::Cow;

use rspack_paths::{Utf8Path as Path, Utf8PathBuf as PathBuf};
use smol_str::SmolStr;

use crate::{RspackHash, RspackHasher};

impl RspackHash for str {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    state.write(self.as_bytes());
  }
}

impl RspackHash for String {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for SmolStr {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for Cow<'_, str> {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_ref().hash(state);
  }
}

impl RspackHash for bool {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    state.write(if *self { b"true" } else { b"false" });
  }
}

macro_rules! impl_content_hash_for_integer {
  ($($ty:ty),+ $(,)?) => {
    $(
      impl RspackHash for $ty {
        #[inline]
        fn hash(&self, state: &mut RspackHasher) {
          let mut buffer = itoa::Buffer::new();
          state.write(buffer.format(*self).as_bytes());
        }
      }
    )+
  };
}

impl_content_hash_for_integer!(
  u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize
);

impl RspackHash for Path {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for PathBuf {
  #[inline]
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}
