use std::{
  collections::{HashMap, HashSet},
  path::Path,
};

use rspack_hash::{
  HashDigest, HashFunction, HashSalt, RspackHash, RspackHashDigest, RspackHasher, write_u64_hex,
};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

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
  let mut derived = RspackHasher::new(&HashFunction::Xxhash64);
  rspack_hash::rspack_hash_object!(&mut derived, {
    "content" => "payload",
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
fn buffered_writer_matches_direct_writes_across_hash_functions() {
  let functions = [
    HashFunction::Xxhash64,
    HashFunction::MD4,
    HashFunction::SHA256,
  ];
  let payload_700: Vec<u8> = (0..700).map(|i| (i * 13 + 5) as u8).collect();
  let exact_512 = vec![0x5a; 512];
  let bytes_16 = *b"0123456789abcdef";
  let bytes_32 = *b"0123456789abcdef0123456789abcdef";
  let bytes_64 = *b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  let bytes_8 = 0x1122_3344_5566_7788u64.to_le_bytes();

  for function in functions {
    // Empty closure and empty slice writes should match an untouched hasher.
    let mut buffered_empty = RspackHasher::new(&function);
    let ret = buffered_empty.with_buffered_writer(|writer| {
      writer.write(b"");
      writer.flush();
      writer.write(b"");
      42usize
    });
    assert_eq!(ret, 42);
    let direct_empty = RspackHasher::new(&function);
    assert_eq!(
      buffered_empty.digest(&HashDigest::Hex),
      direct_empty.digest(&HashDigest::Hex)
    );

    // Exact 512B boundary, oversized writes on empty/non-empty buffer, and mid-stream flush.
    let chunks: &[&[u8]] = &[
      b"",
      &exact_512,
      b"x",
      &payload_700[..600],
      b"abc",
      &payload_700,
      &bytes_16,
    ];
    let mut buffered = RspackHasher::new(&function);
    let mut direct = RspackHasher::new(&function);
    buffered.with_buffered_writer(|writer| {
      writer.write(chunks[0]);
      writer.write(chunks[1]);
      writer.write(chunks[2]);
      writer.write(chunks[3]);
      writer.write(chunks[4]);
      writer.flush();
      writer.write(chunks[5]);
      writer.write(chunks[6]);
    });
    for chunk in chunks {
      direct.write(chunk);
    }
    assert_eq!(
      buffered.digest(&HashDigest::Hex),
      direct.digest(&HashDigest::Hex)
    );

    // Oversized write starting from an empty buffer.
    let mut buffered_big_first = RspackHasher::new(&function);
    let mut direct_big_first = RspackHasher::new(&function);
    buffered_big_first.with_buffered_writer(|writer| {
      writer.write(&payload_700);
      writer.write(b"tail");
    });
    direct_big_first.write(&payload_700);
    direct_big_first.write(b"tail");
    assert_eq!(
      buffered_big_first.digest(&HashDigest::Hex),
      direct_big_first.digest(&HashDigest::Hex)
    );

    // Mixed specialized widths (1, 3, 7, 8, 16, 24, 32, 64) crossing 512B multiple times.
    let mut buffered_mixed = RspackHasher::new(&function);
    let mut direct_mixed = RspackHasher::new(&function);
    buffered_mixed.with_buffered_writer(|writer| {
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
          writer.write(part);
        }
        if i % 5 == 0 {
          writer.flush();
        }
      }
    });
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
        direct_mixed.write(part);
      }
    }
    assert_eq!(
      buffered_mixed.digest(&HashDigest::Hex),
      direct_mixed.digest(&HashDigest::Hex)
    );
  }
}
