use arrayvec::ArrayString;

pub const START_LOWERCASE_ALPHABET_CODE: u32 = b'a' as u32;
pub const START_UPPERCASE_ALPHABET_CODE: u32 = b'A' as u32;
pub const DELTA_A_TO_Z: u32 = b'z' as u32 - START_LOWERCASE_ALPHABET_CODE + 1u32;
pub const NUMBER_OF_IDENTIFIER_START_CHARS: u32 = DELTA_A_TO_Z * 2u32 + 2u32; // a-z A-Z _ $
pub const NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS: u32 = NUMBER_OF_IDENTIFIER_START_CHARS + 10u32; // a-z A-Z _ $ 0-9

pub(crate) const IDENTIFIER_START_CHARS: &[u8; NUMBER_OF_IDENTIFIER_START_CHARS as usize] =
  b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_$";
const IDENTIFIER_CONTINUATION_CHARS: &[u8; NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS as usize] =
  b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$";

// A u32 needs at most six ASCII characters: 54 * 64^5 > u32::MAX.
pub(crate) fn number_to_identifier_inline(n: u32) -> ArrayString<6> {
  let mut name = ArrayString::new();
  name.push(IDENTIFIER_START_CHARS[(n % NUMBER_OF_IDENTIFIER_START_CHARS) as usize] as char);
  let rest = n / NUMBER_OF_IDENTIFIER_START_CHARS;
  if rest != 0 {
    push_continuation(&mut name, rest);
  }
  name
}

fn push_continuation(name: &mut ArrayString<6>, mut n: u32) {
  loop {
    name.push(
      IDENTIFIER_CONTINUATION_CHARS[(n % NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS) as usize] as char,
    );
    n /= NUMBER_OF_IDENTIFIER_CONTINUATION_CHARS;
    if n == 0 {
      break;
    }
  }
}

pub fn number_to_identifier(n: u32) -> String {
  number_to_identifier_inline(n).as_str().to_owned()
}

pub fn number_to_identifier_continuation(n: u32) -> String {
  let mut name = ArrayString::new();
  push_continuation(&mut name, n);
  name.as_str().to_owned()
}
