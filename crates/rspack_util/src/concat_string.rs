/// Concatenates string-like values into a preallocated `String`.
/// Each argument is evaluated once, from left to right.
#[macro_export]
macro_rules! concat_string {
  () => {
    ::std::string::String::new()
  };
  ($($s:expr),+ $(,)?) => {
    // The match keeps temporary strings alive while we borrow their slices.
    match [$(::std::convert::AsRef::<str>::as_ref(&$s)),+] {
      parts => {
        let len = parts.iter().map(|s| s.len()).sum();
        let mut buf = ::std::string::String::with_capacity(len);
        for part in parts {
          buf.push_str(part);
        }
        buf
      }
    }
  };
}
