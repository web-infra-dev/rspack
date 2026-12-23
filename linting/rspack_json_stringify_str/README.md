# rspack_json_stringify_str

Use `rspack_util::json_stringify_str` to quote and escape a single Rust string.
Only this helper should call `json_escape_simd::escape` directly, so callers
can share the same implementation. Use `json_escape_simd::escape_into` when
appending a quoted string to an existing byte buffer.

```rust
let name = String::from("main");
let json = rspack_util::json_stringify_str(&name);
```

The lint rejects calls to `simd_json::to_string`, `serde_json::to_string`,
`rspack_util::json_stringify` and their `_pretty` variants when the argument
resolves to `str` or `String` after peeling references. Pretty printing adds
no formatting to a single JSON string.

Keep generic serialization for arrays, optional values and types with custom
`Serialize` implementations. For example, a module ID can serialize as a number.
