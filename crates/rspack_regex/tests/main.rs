macro_rules! regex {
  // `()` indicates that the macro takes no argument.
  ($pat:literal) => {
    // The macro will expand into the contents of this block.
    RspackRegex::with_flags($pat, "").expect("should compiled")
  };
  ($pat:literal, $flags:ident) => {
    // The macro will expand into the contents of this block.
    RspackRegex::with_flags($pat, stringify!($flags)).expect("should compiled")
  };
}

#[cfg(test)]
mod test_regex {

  use rspack_regex::RspackRegex;

  #[test]
  fn test_basic() {
    // should not panic

    assert!(RspackRegex::with_flags("test\\\\", "").is_ok());
  }

  #[test]
  fn literal_substring() {
    let literal = regex!("node_modules");
    assert!(literal.test("my_node_modules_backup"));
    assert!(!literal.test("NODE_MODULES"));
    assert_eq!(literal.capture("src/index.js", 0), None);

    let unicode = regex!("模块");
    let text = "📦我的模块名";
    assert!(unicode.test(text));
    assert_eq!(unicode.capture(text, 0), Some("模块"));
    assert_eq!(unicode.capture(text, 1), None);
  }

  #[test]
  fn preserve_flags_and_metacharacters() {
    assert_eq!(regex!("foo", i).capture("aFOOb", 0), Some("FOO"));
    assert_eq!(regex!("f(o+)").capture("fooo", 1), Some("ooo"));

    let escaped = regex!(r"foo\.js");
    assert!(escaped.test("foo.js"));
    assert!(!escaped.test("fooXjs"));
  }

  #[test]
  fn escaped_literal_captures() {
    let path = regex!(r"\/node_modules\/");
    assert_eq!(
      path.capture("📦/node_modules/pkg", 0),
      Some("/node_modules/")
    );
    assert!(!path.test(r"src\node_modules\pkg"));
    assert_eq!(
      regex!(r"foo\\bar").capture(r"src\foo\bar", 0),
      Some(r"foo\bar")
    );
  }

  #[test]
  fn path_segment_followed_by_non_dot() {
    let managed = regex!(r"[\\/]node_modules[\\/][^.]");
    assert!(!managed.test("/node_modules/"));
    assert!(!managed.test("/node_modules/.cache"));
    assert!(!managed.test("/my_node_modules/pkg"));
    let nested = r"src/node_modules/.pnpm/pkg\node_modules/中文";
    assert!(managed.test(nested));
    assert_eq!(managed.capture(nested, 0), Some(r"\node_modules/中"));
    assert_eq!(managed.capture(nested, 1), None);

    let vendor = regex!(r"[\\/]vendor[\\/][^.]");
    assert_eq!(vendor.capture("/vendor//pkg", 0), Some("/vendor//"));
    assert!(vendor.test("/vendor/\n"));
    assert_eq!(
      regex!(r"[\\/]vendor[\\/]").capture("/vendor/.x", 0),
      Some("/vendor/")
    );
  }

  #[test]
  fn preserve_js_escape_semantics() {
    let identity = regex!(r"foo\a");
    assert_eq!(identity.capture("fooa", 0), Some("fooa"));
    assert!(!identity.test("foo\x07"));
    // In JS without the v flag, '&' is a member of this character class.
    assert_eq!(regex!(r"[a&&a]b").capture("&b", 0), Some("&b"));
  }

  #[test]
  fn case() {
    let ends_with_js = regex!("\\.js$");
    let ends_with_js_ignore_case = regex!("\\.js$", i);
    // case sensitive
    assert!(ends_with_js.test(".js"));
    assert!(!ends_with_js.test(".JS"));
    // ignore case
    assert!(ends_with_js_ignore_case.test(".js"));
    assert!(ends_with_js_ignore_case.test(".JS"));

    let extensions = regex!(r"\.(js|longext)$", i);
    assert!(extensions.test("文.JS"));
    assert!(extensions.test(".LONGEXT"));
    assert!(!extensions.test("longext"));
    // The case bit distinguishes the dot from 0x0e and must be kept for punctuation.
    assert!(!extensions.test("file\x0eJS"));
    assert_eq!(extensions.capture("file.Js", 1), Some("Js"));

    let mixed = regex!(r"\.(WebManifest|PDF|txt)$", i);
    assert!(mixed.test("app.webMANIFEST"));
    assert!(mixed.test("文.pdf"));
    assert!(!mixed.test("app.webmanifest.js"));
    assert_eq!(mixed.capture("app.PdF", 1), Some("PdF"));

    let sensitive = regex!(r"\.(webmanifest|pdf)$");
    assert!(sensitive.test("app.webmanifest"));
    assert!(sensitive.test("app.pdf"));
    assert!(!sensitive.test("app.PDF"));

    let nul = regex!(r"\x00js$");
    assert!(!nul.test("js"));
    assert!(nul.test("\0js"));
  }

  #[test]
  fn rust_regex_constructor() {
    let regex = RspackRegex::new_rust_regex("^foo$", "").expect("should compile");
    assert!(regex.test("foo"));
    assert!(!regex.test("foobar"));
  }
}
