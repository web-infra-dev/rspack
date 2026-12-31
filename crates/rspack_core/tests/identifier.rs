use std::borrow::Cow;

use rspack_core::{escape_identifier, to_identifier};

#[test]
fn borrows_identifiers_with_isolated_underscores() {
  for name in ["_", "node_modules", "_foo_bar_"] {
    assert!(matches!(escape_identifier(name), Cow::Borrowed(s) if s == name));
    assert!(matches!(to_identifier(name), Cow::Borrowed(s) if s == name));
  }
}

#[test]
fn preserves_escaping_around_underscores() {
  assert_eq!(escape_identifier("a_b__c"), "a_b_c");
  assert_eq!(escape_identifier("a_b_./c"), "a_b_c");
  assert_eq!(escape_identifier("a_名_b"), "a_b");
  assert_eq!(escape_identifier("0_foo"), "0_foo");
  assert_eq!(to_identifier("0_foo"), "_0_foo");
}
