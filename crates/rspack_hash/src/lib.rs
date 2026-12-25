use std::{
  fmt,
  hash::{Hash, Hasher},
  mem::MaybeUninit,
  sync::Arc,
};

use base64_simd::{AsOut, STANDARD, URL_SAFE_NO_PAD};
use md4::Digest;
use rspack_cacheable::{cacheable, with::AsPreset};
pub use rspack_macros::RspackHash;
use rspack_util::MergeFrom;
use smol_str::SmolStr;
use xxhash_rust::{
  xxh3::{Xxh3Default, xxh3_64, xxh3_128},
  xxh64::{Xxh64, xxh64},
};

mod hashable;
pub use hashable::UnorderedHasher;

#[derive(Debug, Clone, Copy)]
pub enum HashFunction {
  Xxhash64,
  MD4,
  SHA256,
}

impl From<&str> for HashFunction {
  fn from(value: &str) -> Self {
    match value {
      "xxhash64" => HashFunction::Xxhash64,
      "md4" => HashFunction::MD4,
      "sha256" => HashFunction::SHA256,
      _ => panic!("Unsupported hash function: '{value}'. Expected one of: xxhash64, md4, sha256"),
    }
  }
}

impl MergeFrom for HashFunction {
  fn merge_from(self, other: &Self) -> Self {
    *other
  }
}

#[derive(Debug, Clone, Copy)]
pub enum HashDigest {
  Hex,
  Base64,
  Base64Url,
  Base62,
  Base58,
  Base52,
  Base49,
  Base36,
  Base32,
  Base26,
}

impl From<&str> for HashDigest {
  fn from(value: &str) -> Self {
    match value {
      "hex" => HashDigest::Hex,
      "base64" => HashDigest::Base64,
      "base64url" => HashDigest::Base64Url,
      "base62" => HashDigest::Base62,
      "base58" => HashDigest::Base58,
      "base52" => HashDigest::Base52,
      "base49" => HashDigest::Base49,
      "base36" => HashDigest::Base36,
      "base32" => HashDigest::Base32,
      "base26" => HashDigest::Base26,
      _ => panic!(
        "Unsupported hash digest: '{value}'. Expected one of: hex, base64, base64url, base62, base58, base52, base49, base36, base32, base26"
      ),
    }
  }
}

impl MergeFrom for HashDigest {
  fn merge_from(self, other: &Self) -> Self {
    *other
  }
}

#[derive(Debug, Clone, Hash, Default)]
pub enum HashSalt {
  #[default]
  None,
  Salt(SmolStr),
}

impl<T> From<Option<T>> for HashSalt
where
  T: Into<SmolStr>,
{
  fn from(value: Option<T>) -> Self {
    match value {
      Some(salt) => Self::Salt(salt.into()),
      None => Self::None,
    }
  }
}

impl MergeFrom for HashSalt {
  fn merge_from(self, other: &Self) -> Self {
    if matches!(other, HashSalt::None) {
      self
    } else {
      other.clone()
    }
  }
}

const BUFFERED_HASHER_CAPACITY: usize = 256;

#[derive(Clone, Copy)]
enum RspackHasherKind {
  Xxhash64,
  Xxh3,
  MD4,
  SHA256,
}

impl RspackHasherKind {
  fn new_state(self) -> RspackHasherState {
    match self {
      Self::Xxhash64 => RspackHasherState::Xxhash64(Xxh64::new(0)),
      Self::Xxh3 => RspackHasherState::Xxh3 {
        hasher: Box::default(),
        flushed: false,
      },
      Self::MD4 => RspackHasherState::MD4(Box::new(md4::Md4::new())),
      Self::SHA256 => RspackHasherState::SHA256(Box::new(sha2::Sha256::new())),
    }
  }

  fn digest_one_shot(self, bytes: &[u8], digest: &HashDigest) -> RspackHashDigest {
    match self {
      Self::Xxhash64 => {
        let buf = xxh64(bytes, 0).to_be_bytes();
        RspackHashDigest::new(&buf, digest)
      }
      Self::Xxh3 => {
        let buf = xxh3_128(bytes).to_be_bytes();
        RspackHashDigest::new(&buf, digest)
      }
      Self::MD4 => {
        let buf = md4::Md4::digest(bytes);
        RspackHashDigest::new(&buf, digest)
      }
      Self::SHA256 => {
        let buf = sha2::Sha256::digest(bytes);
        RspackHashDigest::new(&buf, digest)
      }
    }
  }

  fn finish_one_shot(self, bytes: &[u8]) -> u64 {
    match self {
      Self::Xxhash64 => xxh64(bytes, 0),
      Self::Xxh3 => xxh3_64(bytes),
      Self::MD4 => {
        let hash = md4::Md4::digest(bytes);
        u64::from_be_bytes(
          hash[..8]
            .try_into()
            .expect("md4 digest length is at least 8"),
        )
      }
      Self::SHA256 => {
        let hash = sha2::Sha256::digest(bytes);
        u64::from_be_bytes(
          hash[..8]
            .try_into()
            .expect("sha256 digest length is at least 8"),
        )
      }
    }
  }
}

#[derive(Clone)]
enum RspackHasherState {
  Xxhash64(Xxh64),
  Xxh3 {
    hasher: Box<Xxh3Default>,
    flushed: bool,
  },
  MD4(Box<md4::Md4>),
  SHA256(Box<sha2::Sha256>),
}

impl RspackHasherState {
  #[inline]
  fn write(&mut self, bytes: &[u8]) {
    match self {
      Self::Xxhash64(hasher) => hasher.write(bytes),
      Self::Xxh3 { hasher, flushed } => {
        *flushed = true;
        hasher.update(bytes);
      }
      Self::MD4(hasher) => hasher.update(bytes),
      Self::SHA256(hasher) => hasher.update(bytes),
    }
  }

  fn digest_with_tail(self, tail: &[u8], digest: &HashDigest) -> RspackHashDigest {
    match self {
      Self::Xxhash64(mut hasher) => {
        if !tail.is_empty() {
          hasher.write(tail);
        }
        let buf = hasher.finish().to_be_bytes();
        RspackHashDigest::new(&buf, digest)
      }
      Self::Xxh3 {
        mut hasher,
        flushed,
      } => {
        let buf = if !flushed {
          xxh3_128(tail).to_be_bytes()
        } else {
          if !tail.is_empty() {
            hasher.update(tail);
          }
          hasher.digest128().to_be_bytes()
        };
        RspackHashDigest::new(&buf, digest)
      }
      Self::MD4(mut hash) => {
        if !tail.is_empty() {
          hash.update(tail);
        }
        let buf = hash.finalize();
        RspackHashDigest::new(&buf, digest)
      }
      Self::SHA256(mut hash) => {
        if !tail.is_empty() {
          hash.update(tail);
        }
        let buf = hash.finalize();
        RspackHashDigest::new(&buf, digest)
      }
    }
  }

  fn finish_with_tail(&self, tail: &[u8]) -> u64 {
    match self {
      Self::Xxhash64(hasher) => {
        if tail.is_empty() {
          hasher.finish()
        } else {
          let mut cloned = hasher.clone();
          cloned.write(tail);
          cloned.finish()
        }
      }
      Self::Xxh3 { hasher, flushed } => {
        if !*flushed {
          xxh3_64(tail)
        } else if tail.is_empty() {
          hasher.digest()
        } else {
          let mut cloned = (**hasher).clone();
          cloned.update(tail);
          cloned.digest()
        }
      }
      Self::MD4(hasher) => {
        let mut cloned = (**hasher).clone();
        if !tail.is_empty() {
          cloned.update(tail);
        }
        let hash = cloned.finalize();
        u64::from_be_bytes(
          hash[..8]
            .try_into()
            .expect("md4 digest length is at least 8"),
        )
      }
      Self::SHA256(hasher) => {
        let mut cloned = (**hasher).clone();
        if !tail.is_empty() {
          cloned.update(tail);
        }
        let hash = cloned.finalize();
        u64::from_be_bytes(
          hash[..8]
            .try_into()
            .expect("sha256 digest length is at least 8"),
        )
      }
    }
  }
}

/// Hasher used for webpack-compatible content hashes.
///
/// `RspackHasher` is the stateful writer behind output hashes such as full hash,
/// chunk hash, content hash and module/runtime hashes that affect generated
/// assets or persistent cache correctness. Inputs should be written through
/// [`RspackHash`] so the serialized form can follow webpack content-hash
/// semantics instead of Rust collection-key hashing semantics.
///
/// Small writes are batched into an inline stack buffer and the streaming hash
/// state is initialized lazily on the first flush or oversized write. Inputs
/// that fit entirely inside the buffer are finalized with one-shot hash
/// functions without initializing or cloning streaming state. Cloning flushes
/// any pending buffered bytes into the cloned streaming state so the clone
/// starts with an empty buffer.
pub struct RspackHasher {
  state: Option<RspackHasherState>,
  kind: RspackHasherKind,
  len: usize,
  buf: [MaybeUninit<u8>; BUFFERED_HASHER_CAPACITY],
}

impl Clone for RspackHasher {
  fn clone(&self) -> Self {
    let buffered = self.buffered_bytes();
    let state = match &self.state {
      None if buffered.is_empty() => None,
      None => {
        let mut state = self.kind.new_state();
        state.write(buffered);
        Some(state)
      }
      Some(state) => {
        let mut cloned = state.clone();
        if !buffered.is_empty() {
          cloned.write(buffered);
        }
        Some(cloned)
      }
    };
    Self {
      state,
      kind: self.kind,
      len: 0,
      buf: [MaybeUninit::uninit(); BUFFERED_HASHER_CAPACITY],
    }
  }
}

/// Content-hash input contract for values that participate in `RspackHasher`.
///
/// This trait is intentionally separate from [`std::hash::Hash`]. `Hash` is for
/// hash-map/set keys and is free to optimize around Rust data-structure needs,
/// including implementation details that may change with the standard library
/// or with local keying requirements. `RspackHash` is for stable,
/// webpack-aligned content hashing: implement it only for data that should
/// affect emitted asset hashes, runtime/module hashes, or persistent cache
/// content keys.
///
/// Keeping the two traits separate lets Rspack tune key hashing independently
/// without changing content hash behavior, and lets content hashing encode the
/// same logical inputs webpack uses rather than the shape of Rust data
/// structures.
pub trait RspackHash {
  fn hash(&self, state: &mut RspackHasher);
}

#[inline]
pub fn hash_by_json<T: serde::Serialize>(value: &T, state: &mut RspackHasher) {
  let json = simd_json::to_string(value).expect("should be able to serialize value for hash");
  state.write(json.as_bytes());
}

#[inline]
pub fn write_u64_hex(value: u64, state: &mut RspackHasher) {
  if value == 0 {
    state.write(b"0");
    return;
  }

  let bytes = value.to_be_bytes();
  let first = bytes
    .iter()
    .position(|&byte| byte != 0)
    .expect("zero value should have returned");
  let mut output = [0; 16];
  let encoded = hex(&bytes[first..], &mut output).as_bytes();

  if bytes[first] < 0x10 {
    state.write(&encoded[1..]);
  } else {
    state.write(encoded);
  }
}

#[macro_export]
macro_rules! rspack_hash_object {
  ($state:expr, {}) => {{
    $state.write(b"{}");
  }};
  ($state:expr, { $first_key:literal => $first_value:expr $(, $key:literal => $value:expr)* $(,)? }) => {{
    let state = &mut *($state);
    state.write(::core::concat!("{", $first_key, ":").as_bytes());
    $crate::RspackHash::hash(&$first_value, state);
    $(
      state.write(::core::concat!(",", $key, ":").as_bytes());
      $crate::RspackHash::hash(&$value, state);
    )*
    state.write(b"}");
  }};
  ($state:expr, { $first_key:expr => $first_value:expr $(, $key:expr => $value:expr)* $(,)? }) => {{
    let state = &mut *($state);
    state.write(b"{");
    $crate::RspackHash::hash($first_key, state);
    state.write(b":");
    $crate::RspackHash::hash(&$first_value, state);
    $(
      state.write(b",");
      $crate::RspackHash::hash($key, state);
      state.write(b":");
      $crate::RspackHash::hash(&$value, state);
    )*
    state.write(b"}");
  }};
}

#[macro_export]
macro_rules! rspack_hash_update {
  ($state:expr, $($value:expr),+ $(,)?) => {
    $(
      $state.update(&$value);
    )+
  };
}

impl fmt::Debug for RspackHasher {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self.kind {
      RspackHasherKind::Xxhash64 => write!(f, "RspackHasher(Xxhash64)"),
      RspackHasherKind::Xxh3 => write!(f, "RspackHasher(Xxh3)"),
      RspackHasherKind::MD4 => write!(f, "RspackHasher(MD4)"),
      RspackHasherKind::SHA256 => write!(f, "RspackHasher(SHA256)"),
    }
  }
}

impl RspackHasher {
  #[inline]
  fn from_kind(kind: RspackHasherKind) -> Self {
    Self {
      state: None,
      kind,
      len: 0,
      buf: [MaybeUninit::uninit(); BUFFERED_HASHER_CAPACITY],
    }
  }

  pub fn new(function: &HashFunction) -> Self {
    let kind = match function {
      HashFunction::Xxhash64 => RspackHasherKind::Xxhash64,
      HashFunction::MD4 => RspackHasherKind::MD4,
      HashFunction::SHA256 => RspackHasherKind::SHA256,
    };
    Self::from_kind(kind)
  }

  pub fn with_salt(function: &HashFunction, salt: &HashSalt) -> Self {
    let mut this = Self::new(function);
    if let HashSalt::Salt(salt) = salt {
      this.write(salt.as_bytes());
    }
    this
  }

  #[inline]
  fn buffered_bytes(&self) -> &[u8] {
    // SAFETY: `self.len <= BUFFERED_HASHER_CAPACITY` and `self.buf[..self.len]` is always initialized.
    unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), self.len) }
  }

  /// Flushes any buffered bytes into the underlying hash state.
  pub fn flush(&mut self) {
    if self.len > 0 {
      // SAFETY: `self.len <= BUFFERED_HASHER_CAPACITY` and `self.buf[..self.len]` is initialized.
      let initialized =
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), self.len) };
      let state = self.state.get_or_insert_with(|| self.kind.new_state());
      state.write(initialized);
      self.len = 0;
    }
  }

  #[inline]
  pub fn digest(mut self, digest: &HashDigest) -> RspackHashDigest {
    self.digest_mut(digest)
  }

  fn digest_mut(&mut self, digest: &HashDigest) -> RspackHashDigest {
    // SAFETY: `self.len <= BUFFERED_HASHER_CAPACITY` and `self.buf[..self.len]` is initialized.
    let buffered = unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), self.len) };
    match self.state.take() {
      None => self.kind.digest_one_shot(buffered, digest),
      Some(state) => state.digest_with_tail(buffered, digest),
    }
  }

  #[inline]
  pub fn update<T: RspackHash + ?Sized>(&mut self, value: &T) {
    value.hash(self);
  }

  pub fn write(&mut self, bytes: &[u8]) {
    let remaining = BUFFERED_HASHER_CAPACITY - self.len;
    if bytes.len() > remaining {
      self.write_slow(bytes);
      return;
    }
    // SAFETY: `self.len <= BUFFERED_HASHER_CAPACITY` is a struct invariant, and
    // `bytes.len() <= BUFFERED_HASHER_CAPACITY - self.len` ensures the destination range
    // is in-bounds and non-overlapping with `bytes`.
    unsafe {
      std::ptr::copy_nonoverlapping(
        bytes.as_ptr(),
        self.buf.as_mut_ptr().add(self.len).cast::<u8>(),
        bytes.len(),
      );
    }
    self.len += bytes.len();
  }

  #[cold]
  #[inline(never)]
  fn write_slow(&mut self, bytes: &[u8]) {
    self.flush();
    if bytes.len() > self.buf.len() {
      let state = self.state.get_or_insert_with(|| self.kind.new_state());
      state.write(bytes);
    } else {
      self.buf[..bytes.len()].write_copy_of_slice(bytes);
      self.len = bytes.len();
    }
  }

  pub(crate) fn new_xxh3() -> Self {
    Self::from_kind(RspackHasherKind::Xxh3)
  }

  pub(crate) fn reset_xxh3(&mut self) {
    self.len = 0;
    if let Some(state) = &mut self.state {
      match state {
        RspackHasherState::Xxh3 { hasher, flushed } => {
          if *flushed {
            hasher.reset();
            *flushed = false;
          }
        }
        _ => unreachable!("UnorderedHasher always uses Xxh3"),
      }
    }
  }

  pub(crate) fn finish_xxh3_128(&mut self) -> u128 {
    // SAFETY: `self.len <= BUFFERED_HASHER_CAPACITY` and `self.buf[..self.len]` is initialized.
    let buffered = unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), self.len) };
    match &mut self.state {
      None => xxh3_128(buffered),
      Some(RspackHasherState::Xxh3 { hasher, flushed }) => {
        if !*flushed {
          xxh3_128(buffered)
        } else {
          if !buffered.is_empty() {
            hasher.update(buffered);
            self.len = 0;
          }
          hasher.digest128()
        }
      }
      _ => unreachable!("UnorderedHasher always uses Xxh3"),
    }
  }

  pub fn finish(&self) -> u64 {
    let buffered = self.buffered_bytes();
    match &self.state {
      None => self.kind.finish_one_shot(buffered),
      Some(state) => state.finish_with_tail(buffered),
    }
  }
}

impl Hasher for RspackHasher {
  fn finish(&self) -> u64 {
    RspackHasher::finish(self)
  }

  fn write(&mut self, bytes: &[u8]) {
    RspackHasher::write(self, bytes);
  }
}

#[cacheable]
#[derive(Debug, Clone, Eq)]
pub struct RspackHashDigest {
  #[cacheable(with=AsPreset)]
  encoded: SmolStr,
}

impl From<&str> for RspackHashDigest {
  fn from(value: &str) -> Self {
    Self {
      encoded: value.into(),
    }
  }
}

impl RspackHashDigest {
  /// `inner ` must be empty or come from a hash up to 256 bits
  pub fn new(inner: &[u8], digest: &HashDigest) -> Self {
    let encoded = match digest {
      HashDigest::Hex => {
        let mut buf = [0; 64];
        let s = hex(inner, &mut buf);
        s.into()
      }
      HashDigest::Base64 => {
        let mut buf = [0; MAX_HASH_ENCODED_LEN];
        STANDARD
          .encode_as_str(inner, buf.as_mut_slice().as_out())
          .into()
      }
      HashDigest::Base64Url => {
        let mut buf = [0; MAX_HASH_ENCODED_LEN];
        URL_SAFE_NO_PAD
          .encode_as_str(inner, buf.as_mut_slice().as_out())
          .into()
      }
      HashDigest::Base62 => encode_base_n(inner, BASE62_CHARSET),
      HashDigest::Base58 => encode_base_n(inner, BASE58_CHARSET),
      HashDigest::Base52 => encode_base_n(inner, BASE52_CHARSET),
      HashDigest::Base49 => encode_base_n(inner, BASE49_CHARSET),
      HashDigest::Base36 => encode_base_n(inner, BASE36_CHARSET),
      HashDigest::Base32 => encode_base_n(inner, BASE32_CHARSET),
      HashDigest::Base26 => encode_base_n(inner, BASE26_CHARSET),
    };
    Self { encoded }
  }

  pub fn encoded(&self) -> &str {
    &self.encoded
  }

  pub fn rendered(&self, length: usize) -> &str {
    let len = self.encoded.len().min(length);
    &self.encoded[..len]
  }

  pub fn non_numeric_only(self, length: usize) -> Self {
    let rendered = self.rendered(length);
    let Some(&first) = rendered.as_bytes().first() else {
      return self;
    };
    if !rendered.bytes().all(|b| b.is_ascii_digit()) {
      return self;
    }
    let mut encoded = String::with_capacity(self.encoded.len());
    encoded.push(char::from(b'a' + (first - b'0') % 6));
    encoded.push_str(&self.encoded[1..]);
    Self {
      encoded: encoded.into(),
    }
  }
}

impl RspackHash for RspackHashDigest {
  fn hash(&self, state: &mut RspackHasher) {
    RspackHash::hash(self.encoded.as_str(), state);
  }
}

impl Hash for RspackHashDigest {
  fn hash<H: Hasher>(&self, state: &mut H) {
    std::hash::Hash::hash(&self.encoded, state);
  }
}

impl PartialEq for RspackHashDigest {
  fn eq(&self, other: &Self) -> bool {
    self.encoded == other.encoded
  }
}

/// Implement our own hex that is guaranteed to be inlined.
///
/// This will have good performance as it is simple enough to be understood by compiler.
#[inline]
fn hex<'a>(data: &[u8], output: &'a mut [u8]) -> &'a str {
  const HEX_TABLE: &[u8; 16] = b"0123456789abcdef";

  assert!(data.len() * 2 <= output.len());

  let mut i = 0;
  for byte in data {
    output[i] = HEX_TABLE[(byte >> 4) as usize];
    output[i + 1] = HEX_TABLE[(byte & 0x0f) as usize];
    i += 2;
  }

  // # Safety
  //
  // hex is always ascii
  unsafe { std::str::from_utf8_unchecked(&output[..i]) }
}

// Charsets matching webpack's hash-digest.js ENCODE_TABLE.
// See: https://github.com/webpack/webpack/blob/main/lib/util/hash/hash-digest.js
const BASE26_CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const BASE32_CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const BASE36_CHARSET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
const BASE49_CHARSET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ";
const BASE52_CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const BASE58_CHARSET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const BASE62_CHARSET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const MAX_HASH_BYTES_LEN: usize = 32;
const MAX_HASH_ENCODED_LEN: usize = 64;
const SMOL_STR_INLINE_CAP: usize = 23;

/// Encodes raw hash bytes into a base-N string using the given charset.
/// Matches webpack's `encode` in `hash-digest.js`: interprets the buffer as a
/// big-endian integer and converts to the target base by repeated division.
fn encode_base_n(data: &[u8], charset: &[u8]) -> SmolStr {
  if data.is_empty() {
    return SmolStr::default();
  }

  assert!(data.len() <= MAX_HASH_BYTES_LEN);
  let base = charset.len();
  let output_len = encoded_base_n_len(data, base);
  debug_assert!(output_len <= MAX_HASH_ENCODED_LEN);

  if output_len <= SMOL_STR_INLINE_CAP {
    let mut output = vec![0; output_len];
    encode_base_n_into(data, charset, base, output_len, |index, byte| {
      output[index] = byte;
    });
    // SAFETY: all charset bytes are ASCII
    return SmolStr::new_inline(unsafe { std::str::from_utf8_unchecked(&output) });
  }

  let mut output = Arc::<[u8]>::new_uninit_slice(output_len);
  let output_slice = Arc::get_mut(&mut output).expect("new Arc must be unique");
  encode_base_n_into(data, charset, base, output_len, |index, byte| {
    output_slice[index].write(byte);
  });
  // SAFETY: `encode_base_n_into` writes every output slot with ASCII bytes.
  let output = unsafe { output.assume_init() };
  // SAFETY: all charset bytes are ASCII.
  SmolStr::from(unsafe { arc_ascii_bytes_to_str(output) })
}

fn encode_base_n_into(
  data: &[u8],
  charset: &[u8],
  base: usize,
  output_len: usize,
  mut write: impl FnMut(usize, u8),
) {
  let mut output_index = output_len;
  let mut bytes = Vec::with_capacity(data.len());

  let mut remainder = 0usize;
  for &b in data {
    let value = remainder * 256 + b as usize;
    let digit = value / base;
    remainder = value % base;
    if !bytes.is_empty() || digit > 0 {
      bytes.push(digit as u8);
    }
  }
  output_index -= 1;
  write(output_index, charset[remainder]);

  let mut bytes_len = bytes.len();
  while bytes_len > 0 {
    let mut remainder = 0usize;
    let mut next_len = 0;
    for i in 0..bytes_len {
      let b = bytes[i];
      let value = remainder * 256 + b as usize;
      let digit = value / base;
      remainder = value % base;
      if next_len > 0 || digit > 0 {
        bytes[next_len] = digit as u8;
        next_len += 1;
      }
    }
    output_index -= 1;
    write(output_index, charset[remainder]);
    bytes_len = next_len;
  }

  debug_assert_eq!(output_index, 0);
}

fn encoded_base_n_len(data: &[u8], base: usize) -> usize {
  let mut len = 1;
  let mut bytes = Vec::with_capacity(data.len());
  let mut remainder = 0usize;

  for &b in data {
    let value = remainder * 256 + b as usize;
    let digit = value / base;
    remainder = value % base;
    if !bytes.is_empty() || digit > 0 {
      bytes.push(digit as u8);
    }
  }

  let mut bytes_len = bytes.len();
  while bytes_len > 0 {
    let mut remainder = 0usize;
    let mut next_len = 0;
    for i in 0..bytes_len {
      let b = bytes[i];
      let value = remainder * 256 + b as usize;
      let digit = value / base;
      remainder = value % base;
      if next_len > 0 || digit > 0 {
        bytes[next_len] = digit as u8;
        next_len += 1;
      }
    }
    len += 1;
    bytes_len = next_len;
  }

  len
}

unsafe fn arc_ascii_bytes_to_str(output: Arc<[u8]>) -> Arc<str> {
  unsafe { Arc::from_raw(Arc::into_raw(output) as *const str) }
}
