use concat_string::concat_string;

const PREFIX: &str = "./";

fn value() -> String {
  String::from("name")
}

fn with_try() -> Option<String> {
  Some(concat_string!(PREFIX, Some(value())?))
}

fn main() {
  let name = value();
  let pair = (&name, "suffix");
  let _ = concat_string!(PREFIX, &name, pair.0, "/", pair.1);
  let _ = with_try();

  let _ = concat_string!("prefix", value());
  let _ = concat_string!(name.as_str(), &value());
  let _ = concat_string!(format!("{name:?}"));
  let _ = concat_string!(value().as_str());

  use concat_string::concat_string as join;
  let _ = join!(value());

  // An unrelated macro with the same name may borrow its input just once.
  macro_rules! concat_string {
    ($s:expr) => {
      &$s
    };
  }
  let _ = concat_string!(value());
}
