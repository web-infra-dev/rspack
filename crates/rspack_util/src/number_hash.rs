use crate::itoa;

/*
  MIT License http://www.opensource.org/licenses/mit-license.php
  Author Tobias Koppers @sokra
*/

// Port from https://github.com/webpack/webpack/blob/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/util/numberHash.js

const FNV_64_THRESHOLD: usize = 1 << 24;

const FNV_OFFSET_32: u32 = 2_166_136_261;

const FNV_PRIME_32: u32 = 16_777_619;

const MASK_31: u32 = 0x7fff_ffff;

const FNV_OFFSET_64: u64 = 0xCBF2_9CE4_8422_2325;

const FNV_PRIME_64: u64 = 0x0100_0000_01B3;

#[derive(Debug, Clone, Copy)]
pub struct NumberHashState {
  inner: NumberHashStateInner,
  range: usize,
}

#[derive(Debug, Clone, Copy)]
enum NumberHashStateInner {
  Fnv32(u32),
  Fnv64(u64),
}

#[inline]
fn fnv1a32_update_ascii_bytes(mut hash: u32, bytes: &[u8]) -> u32 {
  for &b in bytes {
    hash ^= u32::from(b);
    hash = hash.wrapping_mul(FNV_PRIME_32);
  }
  hash
}

#[cold]
#[inline(never)]
fn fnv1a32_update_utf16(mut hash: u32, s: &str) -> u32 {
  for code_unit in s.encode_utf16() {
    hash ^= u32::from(code_unit);
    hash = hash.wrapping_mul(FNV_PRIME_32);
  }
  hash
}

#[inline]
fn fnv1a32_update(hash: u32, s: &str) -> u32 {
  if s.is_ascii() {
    fnv1a32_update_ascii_bytes(hash, s.as_bytes())
  } else {
    fnv1a32_update_utf16(hash, s)
  }
}

#[inline]
fn fnv1a32(s: &str) -> u32 {
  fnv1a32_update(FNV_OFFSET_32, s) & MASK_31
}

#[inline]
fn fnv1a64_update_ascii_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
  for &b in bytes {
    hash ^= u64::from(b);
    hash = hash.wrapping_mul(FNV_PRIME_64);
  }
  hash
}

#[cold]
#[inline(never)]
fn fnv1a64_update_utf16(mut hash: u64, s: &str) -> u64 {
  for code_unit in s.encode_utf16() {
    hash ^= u64::from(code_unit);
    hash = hash.wrapping_mul(FNV_PRIME_64);
  }
  hash
}

#[inline]
fn fnv1a64_update(hash: u64, s: &str) -> u64 {
  if s.is_ascii() {
    fnv1a64_update_ascii_bytes(hash, s.as_bytes())
  } else {
    fnv1a64_update_utf16(hash, s)
  }
}

#[inline]
fn fnv1a64(s: &str) -> u64 {
  fnv1a64_update(FNV_OFFSET_64, s)
}

#[inline]
pub fn get_number_hash(s: &str, range: usize) -> usize {
  if range < FNV_64_THRESHOLD {
    (fnv1a32(s) as usize) % range
  } else {
    (fnv1a64(s) % (range as u64)) as usize
  }
}

#[inline]
pub fn get_number_hash_state(prefix: &str, range: usize) -> NumberHashState {
  let inner = if range < FNV_64_THRESHOLD {
    NumberHashStateInner::Fnv32(fnv1a32_update(FNV_OFFSET_32, prefix))
  } else {
    NumberHashStateInner::Fnv64(fnv1a64_update(FNV_OFFSET_64, prefix))
  };
  NumberHashState { inner, range }
}

#[inline]
pub fn get_number_hash_combined_from_state(state: NumberHashState, suffix: u64) -> usize {
  match state.inner {
    NumberHashStateInner::Fnv32(mut hash) => {
      if suffix < 10 {
        hash ^= u32::from(b'0') + suffix as u32;
        hash = hash.wrapping_mul(FNV_PRIME_32);
      } else if suffix < 100 {
        let tens = (suffix / 10) as u32;
        let ones = (suffix % 10) as u32;
        hash ^= u32::from(b'0') + tens;
        hash = hash.wrapping_mul(FNV_PRIME_32);
        hash ^= u32::from(b'0') + ones;
        hash = hash.wrapping_mul(FNV_PRIME_32);
      } else {
        let mut suffix_buffer = itoa::Buffer::new();
        hash = fnv1a32_update_ascii_bytes(hash, suffix_buffer.format(suffix).as_bytes());
      }
      ((hash & MASK_31) as usize) % state.range
    }
    NumberHashStateInner::Fnv64(mut hash) => {
      if suffix < 10 {
        hash ^= u64::from(b'0') + suffix;
        hash = hash.wrapping_mul(FNV_PRIME_64);
      } else if suffix < 100 {
        let tens = suffix / 10;
        let ones = suffix % 10;
        hash ^= u64::from(b'0') + tens;
        hash = hash.wrapping_mul(FNV_PRIME_64);
        hash ^= u64::from(b'0') + ones;
        hash = hash.wrapping_mul(FNV_PRIME_64);
      } else {
        let mut suffix_buffer = itoa::Buffer::new();
        hash = fnv1a64_update_ascii_bytes(hash, suffix_buffer.format(suffix).as_bytes());
      }
      (hash % (state.range as u64)) as usize
    }
  }
}

pub fn get_number_hash_combined(prefix: &str, suffix: u64, range: usize) -> usize {
  get_number_hash_combined_from_state(get_number_hash_state(prefix, range), suffix)
}

#[test]
fn test_number_hash() {
  for n in [10, 100, 1000, 10000].iter() {
    let mut set = std::collections::HashSet::new();
    for i in 0..(*n * 200) {
      set.insert(get_number_hash(&format!("{i}"), *n));
      if set.len() >= (*n - 1) {
        break;
      }
    }
    assert_eq!(set.len(), (*n - 1));
  }

  let test_cases = [
    // range = 100
    ("Hello, world!", 100usize, 16usize),
    (
      "You are right, but Rspack is a next-generation super fast bundler developed by the WebInfra team. Written in Rust, it make your build fly like rocket. With perfect support for Webpack ecosystem, it not only fast, but also friendly. Using Rspack, you can build faster and go home earlier.",
      100usize,
      73usize,
    ),
    ("我能吞下玻璃而不伤身体", 100usize, 97usize),
    ("君が笑ってると、僕もうれしくなるんだ。", 100usize, 1usize),
    ("🤣👉🤡", 100usize, 53usize),
    // range = 10 * (1 << 24)
    ("Hello, world!", 167_772_160_usize, 77_102_068_usize),
    (
      "You are right, but Rspack is a next-generation super fast bundler developed by the WebInfra team. Written in Rust, it make your build fly like rocket. With perfect support for Webpack ecosystem, it not only fast, but also friendly. Using Rspack, you can build faster and go home earlier.",
      167_772_160_usize,
      42_705_789_usize,
    ),
    (
      "我能吞下玻璃而不伤身体",
      167_772_160_usize,
      63_515_641_usize,
    ),
    (
      "君が笑ってると、僕もうれしくなるんだ。",
      167_772_160_usize,
      111_837_237_usize,
    ),
    ("🤣👉🤡", 167_772_160_usize, 93_616_649_usize),
  ];

  for (s, range, hash) in test_cases.iter() {
    assert_eq!(get_number_hash(s, *range), *hash);
  }
}

#[test]
fn test_number_hash_combined_matches_concatenated_input() {
  let test_cases = [
    ("module/a.js", 0, 100usize),
    ("module/a.js", 7, 100usize),
    ("我能吞下玻璃而不伤身体", 42, 100usize),
    ("vendor/react/index.js", 12345, 100usize),
    ("chunk~main", 9, 167_772_160_usize),
    (
      "君が笑ってると、僕もうれしくなるんだ。",
      314_159,
      167_772_160_usize,
    ),
  ];

  for (prefix, suffix, range) in test_cases {
    assert_eq!(
      get_number_hash_combined(prefix, suffix, range),
      get_number_hash(&format!("{prefix}{suffix}"), range)
    );
  }
}
