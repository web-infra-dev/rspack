use std::borrow::Cow;

use rspack_util::concat_string;

#[test]
fn evaluates_each_argument_once_in_order() {
  let mut calls = 0;
  let mut next = || {
    calls += 1;
    calls.to_string()
  };

  assert_eq!(concat_string!(next(), ":", next()), "1:2");
  assert_eq!(calls, 2);
}

#[test]
fn borrows_inputs_and_keeps_temporaries_alive() {
  let name = String::from("世界");
  let greeting = Cow::Borrowed("你好");

  assert_eq!(
    concat_string!(greeting, " ", name, String::from("!").as_str(),),
    "你好 世界!"
  );
  assert_eq!(name, "世界");
}

#[test]
fn accepts_empty_and_single_inputs() {
  assert_eq!(concat_string!(), "");
  assert_eq!(concat_string!(""), "");
  assert_eq!(concat_string!("rspack"), "rspack");
}
