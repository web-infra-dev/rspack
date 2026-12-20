use arrayvec::ArrayString;

pub(crate) const START_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_$";
const CONTINUATION_CHARS: &[u8] =
  b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$";

pub(crate) const START_BASE: u32 = START_CHARS.len() as u32;
pub(crate) const CONTINUATION_BASE: u32 = CONTINUATION_CHARS.len() as u32;

// A u32 needs at most six ASCII characters: 54 * 64^5 > u32::MAX.
pub(crate) fn number_to_identifier(mut n: u32) -> ArrayString<6> {
  let mut name = ArrayString::new();
  name.push(START_CHARS[(n % START_BASE) as usize] as char);
  n /= START_BASE;

  while n != 0 {
    name.push(CONTINUATION_CHARS[(n % CONTINUATION_BASE) as usize] as char);
    n /= CONTINUATION_BASE;
  }

  name
}
