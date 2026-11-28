use std::{
  collections::{HashMap, HashSet},
  path::Path,
};

use rspack_hash::{
  HashDigest, HashFunction, HashSalt, RspackHash, RspackHashDigest, RspackHasher, write_u64_hex,
};
use rspack_paths::{
  InternedPath, InternedPathMap, InternedPathSet, RootTable, RootedPath, RootedPathMap,
  RootedPathSet, Utf8PathBuf,
};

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
fn rooted_path_hashes_independently_of_host_root() {
  let root_a = Utf8PathBuf::from(if cfg!(windows) {
    r"C:\machine-a\project"
  } else {
    "/machine-a/project"
  });
  let root_b = Utf8PathBuf::from(if cfg!(windows) {
    r"D:\ci\nested\project"
  } else {
    "/ci/nested/project"
  });

  let (table_a, _) = RootTable::new([("app".to_string(), root_a.clone())]).unwrap();
  let (table_b, _) = RootTable::new([("app".to_string(), root_b.clone())]).unwrap();

  let pa = RootedPath::new(root_a.join("src/index.ts").as_std_path(), &table_a);
  let pb = RootedPath::new(root_b.join("src/index.ts").as_std_path(), &table_b);

  let mut ha = RspackHasher::new(&HashFunction::Xxhash64);
  ha.update(&pa);
  let mut hb = RspackHasher::new(&HashFunction::Xxhash64);
  hb.update(&pb);
  assert_eq!(ha.digest(&HashDigest::Hex), hb.digest(&HashDigest::Hex));

  let qa = RootedPath::new(root_a.join("src/util.ts").as_std_path(), &table_a);
  let qb = RootedPath::new(root_b.join("src/util.ts").as_std_path(), &table_b);

  let mut set_a = RootedPathSet::default();
  set_a.insert(pa.clone());
  set_a.insert(qa.clone());
  let mut set_b = RootedPathSet::default();
  set_b.insert(qb.clone());
  set_b.insert(pb.clone());

  let mut set_ha = RspackHasher::new(&HashFunction::Xxhash64);
  set_ha.update(&set_a);
  let mut set_hb = RspackHasher::new(&HashFunction::Xxhash64);
  set_hb.update(&set_b);
  assert_eq!(
    set_ha.digest(&HashDigest::Hex),
    set_hb.digest(&HashDigest::Hex)
  );

  let mut map_a = RootedPathMap::default();
  map_a.insert(pa, 1u64);
  map_a.insert(qa, 2u64);
  let mut map_b = RootedPathMap::default();
  map_b.insert(qb, 2u64);
  map_b.insert(pb, 1u64);

  let mut map_ha = RspackHasher::new(&HashFunction::Xxhash64);
  map_ha.update(&map_a);
  let mut map_hb = RspackHasher::new(&HashFunction::Xxhash64);
  map_hb.update(&map_b);
  assert_eq!(
    map_ha.digest(&HashDigest::Hex),
    map_hb.digest(&HashDigest::Hex)
  );
}

#[test]
fn rooted_path_hash_distinguishes_root_names_and_external() {
  let root_a = RootedPath::new_rooted("a", "src/x.js");
  let root_b = RootedPath::new_rooted("b", "src/x.js");
  let empty = RootTable::empty();
  let external = RootedPath::new(Path::new("/a/src/x.js"), &empty);

  let digest = |p: &RootedPath| {
    let mut hasher = RspackHasher::new(&HashFunction::Xxhash64);
    hasher.update(p);
    hasher.digest(&HashDigest::Hex)
  };

  assert_ne!(digest(&root_a), digest(&root_b));
  assert_ne!(digest(&root_a), digest(&external));
}
