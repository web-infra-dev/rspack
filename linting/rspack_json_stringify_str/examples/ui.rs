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
  let mut buf = Vec::new();
  rspack_util::json_stringify_str_into(&owned, &mut buf);

  use json_escape_simd::escape as quote;
  let _ = quote(&owned);
  json_escape_simd::escape_into(borrowed, &mut buf);
  let _ = json_stringify_str(borrowed);
  json_stringify_str_into(borrowed, &mut buf);
}

// Only the actual rspack_util helpers may call their respective escapers.
fn json_stringify_str(value: &str) -> String {
  json_escape_simd::escape(value)
}

fn json_stringify_str_into(value: &str, buf: &mut Vec<u8>) {
  use json_escape_simd::escape_into as append;
  append(value, buf);
}
