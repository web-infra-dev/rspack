use rspack_error::{Result, error};
use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use xxhash_rust::xxh64::xxh64;

pub(crate) const FULL_IDENTIFIER_LENGTH: usize = 11;
pub(crate) const FULL_LOWERCASE_ALPHANUMERIC_LENGTH: usize = 13;

const IDENTIFIER_START_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const IDENTIFIER_CONTINUE_CHARS: &[u8] =
  b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const LOWERCASE_ALPHANUMERIC_CHARS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

pub(crate) fn normalize_min_length(min_length: Option<usize>) -> usize {
  min_length
    .filter(|min_length| *min_length != 0)
    .unwrap_or(1)
}

pub(crate) fn validate_min_length(
  min_length: usize,
  max_length: usize,
  plugin_name: &str,
) -> Result<()> {
  if min_length > max_length {
    return Err(error!(
      "'minLength' must not exceed {max_length} for {plugin_name}"
    ));
  }
  Ok(())
}

pub(crate) fn hash_identifier(identifier: &str, salt: u32) -> [u8; FULL_IDENTIFIER_LENGTH] {
  encode_identifier_hash(xxh64(identifier.as_bytes(), u64::from(salt)))
}

pub(crate) fn hash_lowercase_alphanumeric(
  identifier: &str,
  salt: u32,
) -> [u8; FULL_LOWERCASE_ALPHANUMERIC_LENGTH] {
  encode_lowercase_alphanumeric_hash(xxh64(identifier.as_bytes(), u64::from(salt)))
}

fn encode_identifier_hash(mut hash: u64) -> [u8; FULL_IDENTIFIER_LENGTH] {
  let mut identifier = [0; FULL_IDENTIFIER_LENGTH];
  identifier[0] = IDENTIFIER_START_CHARS[(hash % IDENTIFIER_START_CHARS.len() as u64) as usize];
  hash /= IDENTIFIER_START_CHARS.len() as u64;
  for character in &mut identifier[1..] {
    *character =
      IDENTIFIER_CONTINUE_CHARS[(hash % IDENTIFIER_CONTINUE_CHARS.len() as u64) as usize];
    hash /= IDENTIFIER_CONTINUE_CHARS.len() as u64;
  }
  debug_assert_eq!(hash, 0);
  identifier
}

fn encode_lowercase_alphanumeric_hash(mut hash: u64) -> [u8; FULL_LOWERCASE_ALPHANUMERIC_LENGTH] {
  let mut identifier = [0; FULL_LOWERCASE_ALPHANUMERIC_LENGTH];
  for character in &mut identifier {
    *character =
      LOWERCASE_ALPHANUMERIC_CHARS[(hash % LOWERCASE_ALPHANUMERIC_CHARS.len() as u64) as usize];
    hash /= LOWERCASE_ALPHANUMERIC_CHARS.len() as u64;
  }
  debug_assert_eq!(hash, 0);
  identifier
}

pub(crate) const MAX_REHASH_ATTEMPTS: usize = 1024;

pub(crate) struct CompactHashedIdAssigner<const N: usize> {
  min_length: usize,
  used_ids: FxHashSet<SmolStr>,
  used_hashes: FxHashSet<[u8; N]>,
}

impl<const N: usize> CompactHashedIdAssigner<N> {
  pub(crate) fn new(min_length: usize, mut used_ids: FxHashSet<SmolStr>, count: usize) -> Self {
    used_ids.reserve(count);
    Self {
      min_length,
      used_ids,
      used_hashes: FxHashSet::with_capacity_and_hasher(count, Default::default()),
    }
  }

  pub(crate) fn assign<T: for<'a> From<&'a str>>(
    &mut self,
    key: &str,
    hash: [u8; N],
    rehash: impl Fn(&str) -> [u8; N],
  ) -> Option<T> {
    let mut hash = hash;
    for salt in 1..=MAX_REHASH_ATTEMPTS {
      // SAFETY: The hash encoders only emit ASCII characters.
      let hash_str = unsafe { std::str::from_utf8_unchecked(&hash) };
      // Identical keys produce identical hashes whose prefixes are all taken already.
      // Rehash with a salt instead of spending one extra character per duplicate.
      if self.used_hashes.insert(hash)
        && let Some(id) = self.assign_prefix(hash_str)
      {
        return Some(T::from(id));
      }
      hash = rehash(&format!("{key}\0{salt}"));
    }
    None
  }

  fn assign_prefix<'a>(&mut self, hash: &'a str) -> Option<&'a str> {
    let id = (self.min_length..=hash.len())
      .map(|length| &hash[..length])
      .find(|id| !self.used_ids.contains(*id))?;
    self.used_ids.insert(SmolStr::from(id));
    Some(id)
  }
}
