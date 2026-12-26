//! Runtime specs resolve their names through the compilation's runtime names.

use std::{
  cmp::Ordering,
  sync::{Arc, mpsc},
  time::Duration,
};

use rspack_core::{
  RuntimeCondition, RuntimeNameId, RuntimeNames, RuntimeSpec, RuntimeSpecSet,
  cache::{CacheCodec, CacheCodecContext},
  compare_runtime,
};
use rspack_hash::{HashFunction, RspackHash, RspackHasher};

fn hash<T: RspackHash>(value: &T) -> u64 {
  let mut hasher = RspackHasher::new(&HashFunction::Xxhash64);
  RspackHash::hash(value, &mut hasher);
  hasher.finish()
}

#[test]
fn runtime_names_are_ordered_by_name() {
  let runtime_names = Arc::new(RuntimeNames::new());
  // Intern the names out of alphabetical order: iteration must not depend on
  // the order the names were interned in.
  let spec = RuntimeSpec::from_names(&runtime_names, ["runtime_c", "runtime_a", "runtime_b"]);

  assert_eq!(Arc::strong_count(&runtime_names), 1);
  let mut iter = spec.iter(&runtime_names);
  let first = iter.next().expect("first runtime");
  runtime_names.intern("runtime_0");
  let names: Vec<_> = std::iter::once(first).chain(iter).collect();
  assert_eq!(names, ["runtime_a", "runtime_b", "runtime_c"]);

  // `sorted_ids` follows the same order as `iter`.
  let sorted_ids: Vec<RuntimeNameId> = spec.sorted_ids(&runtime_names).collect();
  assert_eq!(
    sorted_ids,
    names
      .iter()
      .map(|name| runtime_names.get(name).expect("interned"))
      .collect::<Vec<_>>()
  );

  // A visitor can register another name while traversing the snapshot.
  let (tx, rx) = mpsc::channel();
  std::thread::spawn(move || {
    let mut visited = Vec::new();
    runtime_names.for_each_sorted_name(|_, name| {
      visited.push(name.to_owned());
      runtime_names.intern("runtime_alias");
    });
    tx.send(visited).expect("send visited names");
  });
  assert_eq!(
    rx.recv_timeout(Duration::from_secs(5))
      .expect("visitor should finish"),
    ["runtime_0", "runtime_a", "runtime_b", "runtime_c"]
  );
}

#[test]
fn frozen_snapshot_serves_reads_and_late_interns() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let spec = RuntimeSpec::from_names(&runtime_names, ["b", "a"]);
  assert_eq!(spec.as_str(&runtime_names), "a_b");

  let mut collection = runtime_names.clone().begin_collection();
  collection.finish();
  assert_eq!(spec.as_str(&runtime_names), "a_b");
  assert!(spec.contains(&runtime_names, "a"));
  assert!(!spec.contains(&runtime_names, "c"));
  assert_eq!(runtime_names.name(runtime_names.intern("a")).as_str(), "a");

  // A name interned after the freeze is added to the snapshot.
  let other = RuntimeSpec::from_names(&runtime_names, ["c"]);
  assert_eq!(other.as_str(&runtime_names), "c");
  assert_eq!(runtime_names.get("c"), Some(runtime_names.intern("c")));

  // A new collection phase keeps the ids stable.
  let mut collection = runtime_names.clone().begin_collection();
  assert_eq!(runtime_names.name(runtime_names.intern("a")).as_str(), "a");
  assert_eq!(spec.as_str(&runtime_names), "a_b");
  assert_eq!(other.as_str(&runtime_names), "c");
  collection.finish();
}

#[test]
fn snapshot_is_frozen_only_after_the_last_collection() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let mut parent = runtime_names.clone().begin_collection();
  let mut child = runtime_names.clone().begin_collection();

  child.finish();
  // The parent is still collecting names, so its child must not freeze the
  // shared snapshot.
  assert!(format!("{runtime_names:?}").contains("RuntimeNameInterner"));

  parent.finish();
  assert!(format!("{runtime_names:?}").contains("FrozenRuntimeNameInterner"));
}

#[test]
fn cacheable_roundtrip_interns_into_the_context_names() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let spec = RuntimeSpec::from_names(&runtime_names, ["b", "a"]);

  let codec = CacheCodec::new(None, CacheCodecContext::new(runtime_names.clone()));
  let bytes = codec.encode(&spec).expect("encode");
  let restored: RuntimeSpec = codec.decode(&bytes).expect("decode");
  assert_eq!(restored, spec);
  assert_eq!(restored.as_str(&runtime_names), "a_b");

  // Another compiler decoding the same entry interns the cached names into its
  // own runtime names instead.
  let other_names = Arc::new(RuntimeNames::new());
  other_names.intern("unrelated");
  let other_codec = CacheCodec::new(None, CacheCodecContext::new(other_names.clone()));
  let other: RuntimeSpec = other_codec.decode(&bytes).expect("decode");
  assert_eq!(other.as_str(&other_names), "a_b");
  assert_ne!(other.bits(), spec.bits());
  assert_eq!(other.remap(&other_names, &runtime_names), spec);

  let conditional = RuntimeCondition::Spec(spec).by_name(&runtime_names);
  let data = codec.encode(&conditional).expect("encode condition");
  let restored: rspack_core::NamedRuntimeCondition =
    other_codec.decode(&data).expect("decode condition");
  assert_eq!(restored, conditional);
  assert_eq!(hash(&restored), hash(&other.with_names(&other_names)));
}

#[test]
fn identity_key_separates_names_with_underscores() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let pair = RuntimeSpec::from_names(&runtime_names, ["a", "b"]);
  let single = RuntimeSpec::from_name(&runtime_names, "a_b");

  // The joined display key cannot tell the two sets apart.
  assert_eq!(pair.as_str(&runtime_names), "a_b");
  assert_eq!(single.as_str(&runtime_names), "a_b");

  assert_eq!(pair.identity_key(&runtime_names), "a_b");
  assert_eq!(single.identity_key(&runtime_names), "a\\_b");
  assert_ne!(pair, single);
  assert_ne!(
    compare_runtime(&pair, &single, &runtime_names),
    Ordering::Equal
  );
  assert_ne!(
    hash(&pair.with_names(&runtime_names)),
    hash(&single.with_names(&runtime_names))
  );
}

#[test]
fn empty_name_and_empty_set_have_distinct_keys() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let empty_set = RuntimeSpec::default();
  let empty_name = RuntimeSpec::from_name(&runtime_names, "");

  assert_ne!(empty_set, empty_name);
  // The display key keeps the raw name: an empty runtime name is the empty
  // string, as runtime ids and filenames expect.
  assert_eq!(empty_set.as_str(&runtime_names), "");
  assert_eq!(empty_name.as_str(&runtime_names), "");
  // The unambiguous key still separates the empty set from `{""}`.
  assert_eq!(empty_set.identity_key(&runtime_names), "");
  assert_eq!(empty_name.identity_key(&runtime_names), "\\0");
  assert_ne!(
    empty_set.identity_key(&runtime_names),
    empty_name.identity_key(&runtime_names)
  );
  assert_ne!(
    hash(&empty_set.with_names(&runtime_names)),
    hash(&empty_name.with_names(&runtime_names))
  );

  // A multi-name set with an empty name stays distinct from a single name
  // whose text starts with the escape.
  let with_empty = RuntimeSpec::from_names(&runtime_names, ["", "a"]);
  let escaped = RuntimeSpec::from_name(&runtime_names, "_a");
  assert_eq!(with_empty.identity_key(&runtime_names), "\\0_a");
  assert_eq!(escaped.identity_key(&runtime_names), "\\_a");
  assert_ne!(
    hash(&with_empty.with_names(&runtime_names)),
    hash(&escaped.with_names(&runtime_names))
  );
}

#[test]
fn runtime_condition_hash_distinguishes_sets_from_booleans() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let spec = RuntimeSpec::from_name(&runtime_names, "true");
  assert_ne!(
    hash(&RuntimeCondition::Spec(spec).by_name(&runtime_names)),
    hash(&RuntimeCondition::Boolean(true).by_name(&runtime_names))
  );

  // Ordinary runtime names hash like the derived `RuntimeSpec{key:…}` format
  // did before the bitset representation.
  let a_b = RuntimeSpec::from_names(&runtime_names, ["a", "b"]);
  assert_eq!(
    hash(&a_b.with_names(&runtime_names)),
    hash(&"RuntimeSpec{key:a_b}")
  );
}

#[test]
fn merges_keep_high_ids_and_foreign_name_tables() {
  let runtime_names = Arc::new(RuntimeNames::new());
  for index in 0..80 {
    runtime_names.intern(&format!("dummy_{index}"));
  }
  let low = RuntimeSpec::from_name(&runtime_names, "dummy_1");
  let high_a = RuntimeSpec::from_name(&runtime_names, "high_a");
  let high_b = RuntimeSpec::from_name(&runtime_names, "high_b");
  // Both names live above the inline `u64` range of the bitset.
  assert!(high_a.bits().contains(80));
  assert!(high_b.bits().contains(81));

  // All combinations of an inline bit and two high bits, including promotion
  // to a heap set and demotion back to a high singleton.
  let members = ["dummy_63", "dummy_64", "high_b"];
  let sets: Vec<_> = (0..8)
    .map(|mask| {
      RuntimeSpec::from_names(
        &runtime_names,
        members
          .iter()
          .enumerate()
          .filter_map(|(i, &name)| (mask & (1 << i) != 0).then_some(name)),
      )
    })
    .collect();
  for (a, left) in sets.iter().enumerate() {
    assert_eq!(left.len(), a.count_ones() as usize);
    assert_eq!(left.is_empty(), a == 0);
    for (b, right) in sets.iter().enumerate() {
      assert_eq!(left.union(right), sets[a | b]);
      assert_eq!(left.intersect(right), sets[a & b]);
      assert_eq!(left.difference(right), sets[a & !b]);
      assert_eq!(left.is_subset(right), a & !b == 0);
      assert_eq!(left.is_disjoint(right), a & b == 0);
    }
  }
  let high_first =
    RuntimeSpec::from_names(&runtime_names, ["high_b", "high_b", "dummy_63", "dummy_64"]);
  assert_eq!(high_first, sets[7]);
  assert_eq!(
    high_b.ids().collect::<Vec<_>>(),
    [runtime_names.get("high_b").expect("interned")]
  );

  let mut extended = low.clone();
  extended.extend(&high_a);
  extended.extend(&high_b);
  let merged = RuntimeSpec::from_runtimes([&low, &high_a, &high_b]);
  assert_eq!(extended, merged);
  assert_eq!(
    extended.iter(&runtime_names).collect::<Vec<_>>(),
    ["dummy_1", "high_a", "high_b"]
  );

  // Specs from two independent name tables are merged by name.
  let other_names = Arc::new(RuntimeNames::new());
  let web = RuntimeSpec::from_name(&runtime_names, "web");
  let worker = RuntimeSpec::from_name(&other_names, "worker");
  let worker = worker.remap(&other_names, &runtime_names);
  let cross = RuntimeSpec::from_runtimes([&web, &worker]);
  assert_eq!(
    cross.iter(&runtime_names).collect::<Vec<_>>(),
    ["web", "worker"]
  );
  assert!(cross.contains(&runtime_names, "web"));
  assert!(cross.contains(&runtime_names, "worker"));
}

#[test]
fn foreign_name_tables_compare_and_merge_by_name() {
  let first = Arc::new(RuntimeNames::new());
  let second = Arc::new(RuntimeNames::new());
  let web = RuntimeSpec::from_name(&first, "web");
  let worker = RuntimeSpec::from_name(&second, "worker");
  let web_other = RuntimeSpec::from_name(&second, "web");

  // Equal bit positions in different pools must be remapped before set operations.
  assert_eq!(web.bits(), worker.bits());
  let worker = worker.remap(&second, &first);
  let web_other = web_other.remap(&second, &first);
  let mut runtimes = RuntimeSpecSet::default();
  runtimes.set(web.clone());
  assert!(!runtimes.contains(&worker));
  runtimes.set(worker.clone());
  runtimes.set(web.clone());
  assert_eq!(runtimes.len(), 2);
  assert!(runtimes.contains(&web));
  assert!(runtimes.contains(&worker));
  assert!(!web.is_subset(&worker));
  assert!(!worker.is_subset(&web));
  assert!(web.is_disjoint(&worker));

  // The translated runtimes now use the same indices.
  assert!(web.is_subset(&web_other));
  assert!(!web.is_disjoint(&web_other));

  let merged = web.union(&worker);
  assert_eq!(merged.iter(&first).collect::<Vec<_>>(), ["web", "worker"]);
  assert_eq!(web.intersect(&web_other), web);
  assert_eq!(web.intersect(&worker), RuntimeSpec::default());
  assert_eq!(web.difference(&web_other), RuntimeSpec::default());
  assert_eq!(web.difference(&worker), web);

  let mut extended = web;
  extended.extend(&worker);
  assert_eq!(extended, merged);
  // The cached display key is invalidated by `extend`.
  assert_eq!(merged.as_str(&first), "web_worker");
  assert_eq!(extended.as_str(&first), "web_worker");
}

#[test]
fn read_only_lookups_do_not_intern_unknown_names() {
  let runtime_names = Arc::new(RuntimeNames::new());
  let known = RuntimeSpec::from_names(&runtime_names, ["a"]);
  let mut collection = runtime_names.clone().begin_collection();
  collection.finish();

  // Exact lookups report unknown names without inserting them.
  assert!(RuntimeSpec::lookup_name(&runtime_names, "missing").is_none());
  assert!(RuntimeSpec::lookup_names(&runtime_names, ["a", "missing"]).is_none());
  assert_eq!(runtime_names.get("missing"), None);

  // Usage queries skip unknown names: they can never match recorded usage.
  let partial = RuntimeSpec::from_known_names(&runtime_names, ["a", "missing"]);
  assert_eq!(partial, known);
  assert!(RuntimeSpec::from_known_name(&runtime_names, "missing").is_empty());
  assert_eq!(runtime_names.get("missing"), None);
}
