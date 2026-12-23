use rspack_util::json_stringify as stringify;
use simd_json::serde::to_string as encode;

type Text = String;

fn to_string(s: &str) -> String {
  s.to_owned()
}

fn main() {
  let owned = Text::from("hello");
  let borrowed = owned.as_str();

  let _ = simd_json::to_string("hello");
  let _ = encode(&owned);
  let _ = serde_json::to_string(&borrowed);
  let _ = rspack_util::json_stringify(borrowed);
  let _ = stringify(&&owned);
  let _ = simd_json::to_string_pretty(borrowed);
  let _ = serde_json::to_string_pretty(&owned);
  let _ = rspack_util::json_stringify_pretty(borrowed);

  let _ = rspack_util::json_stringify_str(&owned);
  let _ = simd_json::to_string(&[borrowed]);
  let _ = serde_json::to_string(&Some(borrowed));
  let _ = stringify(&42);
  let _ = stringify(&serde_json::Value::String(owned.clone()));
  let _ = simd_json::to_vec(borrowed);
  let _ = serde_json::to_writer(Vec::new(), borrowed);
  let _ = to_string(borrowed);
  json_escape_simd::escape_into(borrowed, &mut Vec::new());

  use json_escape_simd::escape as quote;
  let _ = quote(&owned);
  let _ = json_stringify_str(borrowed);
}

// Only the actual rspack_util helper may call the underlying escaper.
fn json_stringify_str(value: &str) -> String {
  json_escape_simd::escape(value)
}
