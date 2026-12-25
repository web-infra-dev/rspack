use std::collections::{HashMap, HashSet};

use rspack_hash::{
  HashDigest, HashFunction, HashSalt, RspackHash, RspackHashDigest, RspackHasher, write_u64_hex,
};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet, Utf8Path as Path};

#[test]
fn encodes_base64_with_standard_padding() {
  let digest = RspackHashDigest::new(b"\xfb\xef\xff", &HashDigest::Base64);

  assert_eq!(digest.encoded(), "++//");

  let digest = RspackHashDigest::new(b"hello", &HashDigest::Base64);

  assert_eq!(digest.encoded(), "aGVsbG8=");
}

#[test]
fn encodes_base64url_without_padding() {
  let digest = RspackHashDigest::new(b"\xfb\xef\xff", &HashDigest::Base64Url);

  assert_eq!(digest.encoded(), "--__");

  let digest = RspackHashDigest::new(b"hello", &HashDigest::Base64Url);

  assert_eq!(digest.encoded(), "aGVsbG8");
}

#[test]
fn hash_salt_is_written_as_raw_bytes() {
  let salt = HashSalt::Salt("salt".into());
  let salted = RspackHasher::with_salt(&HashFunction::Xxhash64, &salt)
    .digest(&HashDigest::Hex)
    .encoded()
    .to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(b"salt");
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(salted, expected);
}

#[test]
fn writes_u64_hex_without_leading_zeroes() {
  for (value, expected) in [
    (0, "0"),
    (0x0f, "f"),
    (0x10, "10"),
    (0x0abc, "abc"),
    (u64::MAX, "ffffffffffffffff"),
  ] {
    let mut actual = RspackHasher::new(&HashFunction::Xxhash64);
    write_u64_hex(value, &mut actual);
    let actual = actual.digest(&HashDigest::Hex).encoded().to_string();

    let mut expected_hash = RspackHasher::new(&HashFunction::Xxhash64);
    expected_hash.write(expected.as_bytes());
    let expected = expected_hash.digest(&HashDigest::Hex).encoded().to_string();

    assert_eq!(actual, expected);
  }
}

#[test]
fn derive_rspack_hash_skips_marked_fields() {
  #[derive(RspackHash)]
  struct Value {
    content: &'static str,
    #[rspack_hash(skip)]
    _cached: &'static str,
  }

  let mut derived = RspackHasher::new(&HashFunction::Xxhash64);
  derived.update(&Value {
    content: "payload",
    _cached: "cache",
  });
  let derived = derived.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(b"{");
  expected.write(b"content");
  expected.write(b":");
  expected.write(b"payload");
  expected.write(b"}");
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(derived, expected);
}

#[test]
fn derive_rspack_hash_respects_explicit_field_order() {
  #[derive(RspackHash)]
  struct Value {
    #[rspack_hash(order = 1)]
    second: &'static str,
    #[rspack_hash(order = 0)]
    first: &'static str,
  }

  let mut derived = RspackHasher::new(&HashFunction::Xxhash64);
  derived.update(&Value {
    first: "a",
    second: "b",
  });
  let derived = derived.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(b"{");
  expected.write(b"first");
  expected.write(b":");
  expected.write(b"a");
  expected.write(b",");
  expected.write(b"second");
  expected.write(b":");
  expected.write(b"b");
  expected.write(b"}");
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(derived, expected);
}

#[test]
fn option_rspack_hash_skips_none() {
  let mut none = RspackHasher::new(&HashFunction::Xxhash64);
  none.update(&Option::<&str>::None);
  let none = none.digest(&HashDigest::Hex).encoded().to_string();

  let empty = RspackHasher::new(&HashFunction::Xxhash64)
    .digest(&HashDigest::Hex)
    .encoded()
    .to_string();

  assert_eq!(none, empty);

  let mut some = RspackHasher::new(&HashFunction::Xxhash64);
  some.update(&Some("value"));
  let some = some.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(b"value");
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(some, expected);
}

#[test]
fn derive_rspack_hash_can_hash_none_as_null() {
  #[derive(RspackHash)]
  struct Value {
    #[rspack_hash(null_if_none)]
    value: Option<&'static str>,
  }

  let mut none = RspackHasher::new(&HashFunction::Xxhash64);
  none.update(&Value { value: None });
  let none = none.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected_none = RspackHasher::new(&HashFunction::Xxhash64);
  expected_none.write(b"{");
  expected_none.write(b"value");
  expected_none.write(b":");
  expected_none.write(b"null");
  expected_none.write(b"}");
  let expected_none = expected_none.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(none, expected_none);

  let mut some = RspackHasher::new(&HashFunction::Xxhash64);
  some.update(&Value {
    value: Some("present"),
  });
  let some = some.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected_some = RspackHasher::new(&HashFunction::Xxhash64);
  expected_some.write(b"{");
  expected_some.write(b"value");
  expected_some.write(b":");
  expected_some.write(b"present");
  expected_some.write(b"}");
  let expected_some = expected_some.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(some, expected_some);
}

#[test]
fn derive_rspack_hash_hashes_option_field_names() {
  #[derive(RspackHash)]
  struct Value {
    root: Option<&'static str>,
    commonjs: Option<&'static str>,
  }

  let mut root = RspackHasher::new(&HashFunction::Xxhash64);
  root.update(&Value {
    root: Some("x"),
    commonjs: None,
  });
  let root = root.digest(&HashDigest::Hex).encoded().to_string();

  let mut commonjs = RspackHasher::new(&HashFunction::Xxhash64);
  commonjs.update(&Value {
    root: None,
    commonjs: Some("x"),
  });
  let commonjs = commonjs.digest(&HashDigest::Hex).encoded().to_string();

  assert_ne!(root, commonjs);

  let mut expected_root = RspackHasher::new(&HashFunction::Xxhash64);
  expected_root.write(b"{");
  expected_root.write(b"root");
  expected_root.write(b":");
  expected_root.write(b"x");
  expected_root.write(b"}");
  let expected_root = expected_root.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(root, expected_root);
}

#[test]
fn derive_rspack_hash_does_not_use_json_by_default() {
  #[derive(serde::Serialize, RspackHash)]
  struct Value {
    content: &'static str,
  }

  let mut derived = RspackHasher::new(&HashFunction::Xxhash64);
  derived.update(&Value { content: "payload" });
  let derived = derived.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(b"{");
  expected.write(b"content");
  expected.write(b":");
  expected.write(b"payload");
  expected.write(b"}");
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(derived, expected);
}

#[test]
fn derive_rspack_hash_can_use_explicit_json() {
  #[derive(serde::Serialize, RspackHash)]
  #[rspack_hash(json)]
  struct Value {
    content: &'static str,
  }

  let mut derived = RspackHasher::new(&HashFunction::Xxhash64);
  derived.update(&Value { content: "payload" });
  let derived = derived.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(br#"{"content":"payload"}"#);
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(derived, expected);
}

#[test]
fn rspack_hash_object_hashes_object_fields() {
  let mut empty = RspackHasher::new(&HashFunction::Xxhash64);
  rspack_hash::rspack_hash_object!(&mut empty, {});
  let mut expected_empty = RspackHasher::new(&HashFunction::Xxhash64);
  expected_empty.write(b"{}");
  assert_eq!(
    empty.digest(&HashDigest::Hex),
    expected_empty.digest(&HashDigest::Hex)
  );

  let mut derived = RspackHasher::new(&HashFunction::Xxhash64);
  rspack_hash::rspack_hash_object!(&mut derived, {
    "content" => "payload",
    "count" => 42u32,
  });
  let derived = derived.digest(&HashDigest::Hex).encoded().to_string();

  let mut expected = RspackHasher::new(&HashFunction::Xxhash64);
  expected.write(b"{content:payload,count:42}");
  let expected = expected.digest(&HashDigest::Hex).encoded().to_string();

  assert_eq!(derived, expected);

  let dynamic_key = "content";
  let mut dynamic = RspackHasher::new(&HashFunction::Xxhash64);
  rspack_hash::rspack_hash_object!(&mut dynamic, {
    dynamic_key => "payload",
    "count" => 42u32,
  });
  assert_eq!(dynamic.digest(&HashDigest::Hex).encoded(), expected);
}

#[test]
fn hash_set_hashes_independent_of_insertion_order() {
  fn digest(set: &HashSet<&str>) -> String {
    let mut hasher = RspackHasher::new(&HashFunction::Xxhash64);
    hasher.update(set);
    hasher.digest(&HashDigest::Hex).encoded().to_string()
  }

  let mut forward = HashSet::new();
  forward.insert("alpha");
  forward.insert("beta");
  forward.insert("gamma");

  let mut reverse = HashSet::new();
  reverse.insert("gamma");
  reverse.insert("beta");
  reverse.insert("alpha");

  assert_eq!(digest(&forward), digest(&reverse));

  let mut different = HashSet::new();
  different.insert("alpha");
  different.insert("beta");
  different.insert("delta");

  assert_ne!(digest(&forward), digest(&different));

  let empty = HashSet::new();
  assert_ne!(digest(&forward), digest(&empty));

  let mut interned_a = InternedPathSet::default();
  interned_a.insert(InternedPath::from("/a"));
  interned_a.insert(InternedPath::from("/b"));
  let mut interned_b = InternedPathSet::default();
  interned_b.insert(InternedPath::from("/b"));
  interned_b.insert(InternedPath::from("/a"));

  let mut ha = RspackHasher::new(&HashFunction::Xxhash64);
  ha.update(&interned_a);
  let mut hb = RspackHasher::new(&HashFunction::Xxhash64);
  hb.update(&interned_b);
  assert_eq!(ha.digest(&HashDigest::Hex), hb.digest(&HashDigest::Hex));
}

#[test]
fn hash_map_hashes_independent_of_insertion_order_and_respects_boundaries() {
  fn digest(map: &HashMap<&str, &str>) -> String {
    let mut hasher = RspackHasher::new(&HashFunction::Xxhash64);
    hasher.update(map);
    hasher.digest(&HashDigest::Hex).encoded().to_string()
  }

  let mut forward = HashMap::new();
  forward.insert("a", "1");
  forward.insert("b", "2");

  let mut reverse = HashMap::new();
  reverse.insert("b", "2");
  reverse.insert("a", "1");

  assert_eq!(digest(&forward), digest(&reverse));

  let mut changed_value = HashMap::new();
  changed_value.insert("a", "1");
  changed_value.insert("b", "3");
  assert_ne!(digest(&forward), digest(&changed_value));

  let mut left_split = HashMap::new();
  left_split.insert("a,b", "c");

  let mut right_split = HashMap::new();
  right_split.insert("a", "b,c");

  assert_ne!(digest(&left_split), digest(&right_split));

  let mut interned_a = InternedPathMap::default();
  interned_a.insert(InternedPath::from("/a"), 1u64);
  interned_a.insert(InternedPath::from("/b"), 2u64);
  let mut interned_b = InternedPathMap::default();
  interned_b.insert(InternedPath::from("/b"), 2u64);
  interned_b.insert(InternedPath::from("/a"), 1u64);

  let mut ha = RspackHasher::new(&HashFunction::Xxhash64);
  ha.update(&interned_a);
  let mut hb = RspackHasher::new(&HashFunction::Xxhash64);
  hb.update(&interned_b);
  assert_eq!(ha.digest(&HashDigest::Hex), hb.digest(&HashDigest::Hex));
}

#[test]
fn interned_path_hashes_identically_to_path() {
  let raw = "/tmp/example/module.js";
  let interned = InternedPath::from(raw);
  let path = Path::new(raw);

  let mut interned_hasher = RspackHasher::new(&HashFunction::Xxhash64);
  interned_hasher.update(&interned);

  let mut path_hasher = RspackHasher::new(&HashFunction::Xxhash64);
  path_hasher.update(path);

  assert_eq!(
    interned_hasher.digest(&HashDigest::Hex),
    path_hasher.digest(&HashDigest::Hex)
  );
}

#[test]
fn buffered_hasher_matches_single_write_across_hash_functions() {
  let functions = [
    HashFunction::Xxhash64,
    HashFunction::MD4,
    HashFunction::SHA256,
  ];
  let payload_220: Vec<u8> = (0..220).map(|i| (i * 13 + 5) as u8).collect();
  let exact_128 = vec![0x5a; 128];
  let bytes_16 = *b"0123456789abcdef";
  let bytes_32 = *b"0123456789abcdef0123456789abcdef";
  let bytes_64 = *b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  let bytes_8 = 0x1122_3344_5566_7788u64.to_le_bytes();

  for function in functions {
    // Empty writes and explicit flush should match an untouched hasher.
    let mut buffered_empty = RspackHasher::new(&function);
    buffered_empty.write(b"");
    buffered_empty.flush();
    buffered_empty.write(b"");
    let direct_empty = RspackHasher::new(&function);
    assert_eq!(buffered_empty.finish(), direct_empty.finish());
    assert_eq!(
      buffered_empty.digest(&HashDigest::Hex),
      direct_empty.digest(&HashDigest::Hex)
    );

    // Exact 128B boundary, oversized writes on empty/non-empty buffer, and mid-stream flush.
    let chunks: &[&[u8]] = &[
      b"",
      &exact_128,
      b"x",
      &payload_220[..160],
      b"abc",
      &payload_220,
      &bytes_16,
    ];
    let mut combined = Vec::new();
    for chunk in chunks {
      combined.extend_from_slice(chunk);
    }
    let mut buffered = RspackHasher::new(&function);
    buffered.write(chunks[0]);
    buffered.write(chunks[1]);
    buffered.write(chunks[2]);
    buffered.write(chunks[3]);
    buffered.write(chunks[4]);
    buffered.flush();
    buffered.write(chunks[5]);
    buffered.write(chunks[6]);
    let mut single = RspackHasher::new(&function);
    single.write(&combined);
    assert_eq!(buffered.finish(), single.finish());
    assert_eq!(
      buffered.digest(&HashDigest::Hex),
      single.digest(&HashDigest::Hex)
    );

    // Oversized write starting from an empty buffer.
    let mut buffered_big_first = RspackHasher::new(&function);
    buffered_big_first.write(&payload_220);
    buffered_big_first.write(b"tail");
    let mut combined_big_first = payload_220.clone();
    combined_big_first.extend_from_slice(b"tail");
    let mut single_big_first = RspackHasher::new(&function);
    single_big_first.write(&combined_big_first);
    assert_eq!(buffered_big_first.finish(), single_big_first.finish());
    assert_eq!(
      buffered_big_first.digest(&HashDigest::Hex),
      single_big_first.digest(&HashDigest::Hex)
    );

    // Mixed widths (1, 3, 7, 8, 16, 32, 64) crossing 128B multiple times.
    let mut buffered_mixed = RspackHasher::new(&function);
    let mut combined_mixed = Vec::new();
    for i in 0..32u8 {
      let one = [i];
      let three = [i, i.wrapping_add(1), i.wrapping_add(2)];
      let seven = [i; 7];
      for part in [
        &one[..],
        &three[..],
        &seven[..],
        &bytes_8[..],
        &bytes_16[..],
        &bytes_32[..],
        &bytes_64[..],
        &bytes_16[..],
        &bytes_8[..],
      ] {
        buffered_mixed.write(part);
        combined_mixed.extend_from_slice(part);
      }
      if i % 5 == 0 {
        buffered_mixed.flush();
      }
    }
    let mut single_mixed = RspackHasher::new(&function);
    single_mixed.write(&combined_mixed);
    assert_eq!(buffered_mixed.finish(), single_mixed.finish());
    assert_eq!(
      buffered_mixed.digest(&HashDigest::Hex),
      single_mixed.digest(&HashDigest::Hex)
    );

    // Cloning with pending buffered bytes flushes into the clone cleanly and preserves independence.
    let mut base = RspackHasher::new(&function);
    base.write(b"prefix:");
    base.write(b"module-path");
    let mut clone_a = base.clone();
    let mut clone_b = base.clone();
    clone_a.write(b":alpha");
    clone_b.write(b":beta");

    let mut expected_a = RspackHasher::new(&function);
    expected_a.write(b"prefix:module-path:alpha");
    let mut expected_b = RspackHasher::new(&function);
    expected_b.write(b"prefix:module-path:beta");
    let mut expected_base = RspackHasher::new(&function);
    expected_base.write(b"prefix:module-path");

    assert_eq!(clone_a.finish(), expected_a.finish());
    assert_eq!(clone_b.finish(), expected_b.finish());
    assert_eq!(base.finish(), expected_base.finish());
    assert_eq!(
      clone_a.digest(&HashDigest::Hex),
      expected_a.digest(&HashDigest::Hex)
    );
    assert_eq!(
      clone_b.digest(&HashDigest::Hex),
      expected_b.digest(&HashDigest::Hex)
    );
    assert_eq!(
      base.digest(&HashDigest::Hex),
      expected_base.digest(&HashDigest::Hex)
    );
  }
}

#[test]
fn unordered_hasher_matches_across_short_and_long_entries() {
  let short_entries: Vec<String> = (0..16).map(|i| format!("/src/module_{i}.js")).collect();
  let long_entry = format!("/src/{}.js", "a".repeat(320));

  // Verify mixed short + oversized (>128B) entries hash identically regardless of order,
  // including short entries hashed after an oversized entry forces streaming Xxh3 allocation.
  let mut forward = HashSet::new();
  forward.insert(long_entry.as_str());
  for entry in &short_entries {
    forward.insert(entry.as_str());
  }

  let mut reverse = HashSet::new();
  for entry in short_entries.iter().rev() {
    reverse.insert(entry.as_str());
  }
  reverse.insert(long_entry.as_str());

  let mut h1 = RspackHasher::new(&HashFunction::Xxhash64);
  h1.update(&forward);
  let mut h2 = RspackHasher::new(&HashFunction::Xxhash64);
  h2.update(&reverse);
  assert_eq!(h1.digest(&HashDigest::Hex), h2.digest(&HashDigest::Hex));
}
