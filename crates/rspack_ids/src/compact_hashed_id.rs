use rspack_core::ModuleId;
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

pub(crate) fn hash_identifier(identifier: &str, salt: u32) -> u64 {
  xxh64(identifier.as_bytes(), u64::from(salt))
}

pub(crate) fn hash_lowercase_alphanumeric(
  identifier: &str,
  salt: u32,
) -> [u8; FULL_LOWERCASE_ALPHANUMERIC_LENGTH] {
  encode_lowercase_alphanumeric_hash(xxh64(identifier.as_bytes(), u64::from(salt)))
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

// Each row records which next characters have been taken for one prefix.
// Row 0 is the empty prefix. Appending a digit maps row r to 1 + 62*r + digit,
// so the empty, one- and two-character prefixes fit in about 26 KiB.
const RADIX: usize = IDENTIFIER_CONTINUE_CHARS.len();
const PREFIX_ROWS: usize = 1 + RADIX + IDENTIFIER_START_CHARS.len() * RADIX;
const MIN_MODULES_FOR_PREFIX_MASKS: usize = 256;

pub(crate) struct ModuleIdAssigner {
  min_length: usize,
  used_hashes: FxHashSet<u64>,
  prefix_masks: Vec<u64>,
  used_ids: FxHashSet<SmolStr>,
}

impl ModuleIdAssigner {
  pub(crate) fn new(min_length: usize, mut used_ids: FxHashSet<SmolStr>, count: usize) -> Self {
    // Keep all short IDs in one place. Preset IDs already live in the string set.
    let prefix_masks =
      if used_ids.is_empty() && min_length <= 3 && count >= MIN_MODULES_FOR_PREFIX_MASKS {
        vec![0; PREFIX_ROWS]
      } else {
        used_ids.reserve(count);
        Vec::new()
      };
    Self {
      min_length,
      used_hashes: FxHashSet::with_capacity_and_hasher(count, Default::default()),
      prefix_masks,
      used_ids,
    }
  }

  pub(crate) fn try_assign(&mut self, mut hash: u64) -> Option<ModuleId> {
    // The 11-character encoding is lossless. A duplicate full hash must be
    // rehashed even if a longer prefix would still be available.
    if !self.used_hashes.insert(hash) {
      return None;
    }

    let mut bytes = [0; FULL_IDENTIFIER_LENGTH];
    let mut row = 0;
    for pos in 0..FULL_IDENTIFIER_LENGTH {
      let alphabet = if pos == 0 {
        IDENTIFIER_START_CHARS
      } else {
        IDENTIFIER_CONTINUE_CHARS
      };
      let digit = (hash % alphabet.len() as u64) as usize;
      hash /= alphabet.len() as u64;
      bytes[pos] = alphabet[digit];

      let use_mask = pos < 3 && !self.prefix_masks.is_empty();
      if use_mask {
        let mask = &mut self.prefix_masks[row];
        row = 1 + row * RADIX + digit;
        let bit = 1u64 << digit;
        if pos + 1 < self.min_length || *mask & bit != 0 {
          continue;
        }
        *mask |= bit;
      } else if pos + 1 < self.min_length {
        continue;
      }

      let id = std::str::from_utf8(&bytes[..=pos]).expect("module ID alphabets are ASCII");
      if use_mask || self.used_ids.insert(SmolStr::from(id)) {
        return Some(ModuleId::from(id));
      }
    }
    None
  }
}
