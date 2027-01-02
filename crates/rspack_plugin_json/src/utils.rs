use std::borrow::Cow;

const ESCAPE_STRING_LENGTH: usize = 3;
const U2028: &str = "\\u2028";
const U2029: &str = "\\u2029";

fn find_line_separator(bytes: &[u8]) -> Option<usize> {
  let mut offset = 0;
  while let Some(found) = memchr::memchr(0xE2, &bytes[offset..]) {
    let index = offset + found;
    if index + 2 < bytes.len()
      && bytes[index + 1] == 0x80
      && matches!(bytes[index + 2], 0xA8 | 0xA9)
    {
      return Some(index);
    }
    offset = index + 1;
  }
  None
}

pub fn escape_json(input: &str) -> Cow<'_, str> {
  let bytes = input.as_bytes();
  let Some(first_index) = find_line_separator(bytes) else {
    return Cow::Borrowed(input);
  };

  // Length of `\u2028` and `\u2029` are both 3, and would be replaced by raw string
  // `\\u2028` or `\\u2029` which length is 6. Reserve space for at least one
  // replacement; String grows on demand for further matches.
  let mut ret = String::with_capacity(input.len() + (U2028.len() - ESCAPE_STRING_LENGTH));
  ret.push_str(unsafe { input.get_unchecked(..first_index) });
  ret.push_str(if bytes[first_index + 2] == 0xA8 {
    U2028
  } else {
    U2029
  });
  let mut last = first_index + ESCAPE_STRING_LENGTH;
  let mut search_from = last;
  while let Some(found) = find_line_separator(&bytes[search_from..]) {
    let index = search_from + found;
    ret.push_str(unsafe { input.get_unchecked(last..index) });
    ret.push_str(if bytes[index + 2] == 0xA8 {
      U2028
    } else {
      U2029
    });
    last = index + ESCAPE_STRING_LENGTH;
    search_from = last;
  }
  ret.push_str(unsafe { input.get_unchecked(last..) });
  Cow::Owned(ret)
}

pub fn generate_json_parse(
  declaration: &str,
  name: &str,
  assignment: &str,
  json_str: &str,
) -> String {
  let prefix = "/*#__PURE__*/JSON.parse('";
  let suffix = "')";
  let bytes = json_str.as_bytes();

  let escapes =
    memchr::memchr_iter(b'\\', bytes).count() + memchr::memchr_iter(b'\'', bytes).count();

  let mut content = String::with_capacity(
    declaration.len()
      + name.len()
      + assignment.len()
      + prefix.len()
      + json_str.len()
      + escapes
      + suffix.len(),
  );

  content.extend([declaration, name, assignment, prefix]);

  let mut start = 0;
  for pos in memchr::memchr2_iter(b'\\', b'\'', bytes) {
    content.push_str(&json_str[start..pos]);
    content.push('\\');
    start = pos;
  }
  content.push_str(&json_str[start..]);
  content.push_str(suffix);
  content
}

mod test {
  #[test]
  fn test_escape_json() {
    let cases = vec![
      (
        r#"{"LS":" ","PS":" ","escaped":"\\u2028"}"#,
        r#"{"LS":"\u2028","PS":"\u2029","escaped":"\\u2028"}"#,
      ),
      (r#"[" "," ","\\u2028"]"#, r#"["\u2029","\u2028","\\u2028"]"#),
      (r#"{"na\ me": "\ntest"}"#, r#"{"na\ me": "\ntest"}"#),
      (r#"{"a": \n\r\t"a"}"#, r#"{"a": \n\r\t"a"}"#),
      (
        r#"{"\"\\\/\b \f\t\r\n": "\"\\\/\b\f\t \r\n"}"#,
        r#"{"\"\\\/\b\u2028\f\t\r\n": "\"\\\/\b\f\t\u2028\r\n"}"#,
      ),
    ];

    for (source, expected) in cases {
      let escaped = super::escape_json(source);
      assert_eq!(escaped, expected)
    }
  }
}
