use std::{ptr, sync::Arc};

use rspack_core::{
  CodeGenerationResult, CodeGenerationResultBuilder, CodeGenerationResults, ModuleIdentifier,
  RuntimeGlobals, RuntimeNames, RuntimeSpec, TinyBitSet,
};

fn result() -> CodeGenerationResult {
  CodeGenerationResultBuilder::default().build()
}

fn updated_result() -> CodeGenerationResult {
  let mut builder = CodeGenerationResultBuilder::default();
  builder
    .runtime_requirements_mut()
    .insert(RuntimeGlobals::MODULE_ID);
  builder.build()
}

fn runtimes(names: &RuntimeNames, count: usize) -> Vec<RuntimeSpec> {
  (0..count)
    .map(|i| RuntimeSpec::from_name(names, &format!("r{i}")))
    .collect()
}

fn bits(runtime: &RuntimeSpec) -> TinyBitSet {
  runtime.bits().clone()
}

fn first_key<'a>(results: &'a CodeGenerationResults, id: &ModuleIdentifier) -> &'a TinyBitSet {
  results
    .module_results(id)
    .expect("module")
    .iter()
    .next()
    .expect("runtime")
    .0
}

fn assert_order<'a>(
  results: &CodeGenerationResults,
  id: &ModuleIdentifier,
  expected: impl ExactSizeIterator<Item = &'a RuntimeSpec>,
) {
  let row = results.module_results(id).expect("retained module");
  assert_eq!(row.iter().count(), expected.len());
  assert_eq!(row.values().count(), expected.len());
  for ((key, cell), runtime) in row.iter().zip(expected) {
    assert_eq!(key, runtime.bits());
    assert!(ptr::eq(cell, results.get(id, Some(runtime))));
  }
  assert!(
    row
      .values()
      .zip(row.iter())
      .all(|(a, (_, b))| ptr::eq(a, b))
  );
}

#[test]
fn adding_a_worker_keeps_unaffected_runtime_keys_shared() {
  let names = Arc::new(RuntimeNames::new());
  let main = RuntimeSpec::from_name(&names, "main");
  let worker = RuntimeSpec::from_name(&names, "worker");
  let mut results = CodeGenerationResults::new(names);
  let value = result();
  let [a, b, both, entry] = ["a", "b", "both", "entry"].map(ModuleIdentifier::from);
  for id in [a, b, both] {
    results.insert(id, value.clone(), [bits(&main)]);
  }

  results.insert(entry, value.clone(), [bits(&worker)]);
  results.insert(both, value, [bits(&worker)]);

  // A distinct runtime must not materialize one copy of the key per old module.
  assert!(ptr::eq(first_key(&results, &a), first_key(&results, &b)));
  assert!(results.try_get(&a, Some(&worker)).is_err());
  assert!(results.try_get(&entry, Some(&main)).is_err());
  // An unspecified lookup must return the original cell, including when two
  // runtimes share a result. Removing another module must not change this.
  let check = |results: &CodeGenerationResults| {
    for (id, first) in [(a, &main), (entry, &worker), (both, &main)] {
      let expected = results.get(&id, Some(first));
      assert!(ptr::eq(results.get_one(&id), expected));
      assert!(ptr::eq(results.get(&id, None), expected));
    }
  };
  check(&results);
  assert_eq!(results.modules().count(), 4);
  let mut visited = Vec::new();
  results.for_each_hash(&main, [b, both, a], |id, _| visited.push(id));
  assert_eq!(visited, [b, both, a]);
  results.remove(&b);
  check(&results);
  assert!(results.try_get(&b, None).is_err());
}

#[test]
fn standalone_runtime_survives_other_modules_sharing_and_releasing_its_key() {
  let names = Arc::new(RuntimeNames::new());
  let main = RuntimeSpec::from_name(&names, "main");
  let pair = RuntimeSpec::from_names(&names, ["a", "b"]);
  let joined = RuntimeSpec::from_name(&names, "a_b");
  let workers = runtimes(&names, 80);
  let heap = RuntimeSpec::from_names(&names, ["a", "r79"]);
  let [entry, standalone, shared, sibling] =
    ["entry", "standalone", "shared", "sibling"].map(ModuleIdentifier::from);
  let mut results = CodeGenerationResults::new(names);
  let value = result();
  results.insert(entry, value.clone(), [bits(&main)]);

  // Cover all three bitmap representations, including a multi-word set.
  for rt in [&pair, &workers[79], &heap] {
    results.insert(standalone, value.clone(), [bits(rt)]);
    results.insert(standalone, updated_result(), [bits(rt)]);
    assert_order(&results, &standalone, std::iter::once(rt));
    assert!(results.try_get(&standalone, Some(&joined)).is_err());
    assert_eq!(
      results.get_runtime_requirements(&standalone, None),
      RuntimeGlobals::MODULE_ID
    );
    results.insert(shared, value.clone(), [bits(&main), bits(rt)]);
    results.for_each_hash(rt, [standalone, shared], |_, _| {});
    results.remove(&shared).expect("remove shared result");
    results.for_each_hash(rt, [standalone], |_, _| {});

    // A later job for this module must preserve the overwritten first cell.
    results.insert(standalone, value.clone(), [bits(&main)]);
    assert!(results.try_get(&standalone, None).is_err());
    assert!(ptr::eq(
      results.get_one(&standalone),
      results.get(&standalone, Some(rt))
    ));
    assert_eq!(
      results.get_runtime_requirements(&standalone, Some(rt)),
      RuntimeGlobals::MODULE_ID
    );
    results.for_each_hash(&main, [entry, standalone], |_, _| {});
    results.remove(&standalone).expect("remove both results");
  }
  results.insert(sibling, value, [bits(&main)]);
  assert!(ptr::eq(
    first_key(&results, &entry),
    first_key(&results, &sibling)
  ));
}

#[test]
fn extending_a_runtime_leaves_stored_heap_keys_unchanged() {
  let names = Arc::new(RuntimeNames::new());
  let singles = runtimes(&names, 150);
  let original = RuntimeSpec::from_names(&names, ["r0", "r80"]);
  let equal = RuntimeSpec::from_names(&names, ["r80", "r0"]);
  let main = &singles[1];
  let [entry, standalone, indexed] = ["entry", "standalone", "indexed"].map(ModuleIdentifier::from);
  let mut results = CodeGenerationResults::new(names.clone());
  let value = result();
  results.insert(entry, value.clone(), [bits(main)]);
  results.insert(standalone, value.clone(), [bits(&original)]);
  results.insert(
    indexed,
    value,
    std::iter::once(bits(&original)).chain(singles[1..10].iter().map(bits)),
  );

  let pair = RuntimeSpec::from_names(&names, ["r2", "r140"]);
  for extra in [main, &singles[70], &singles[140], &pair] {
    let mut changed = original.clone();
    changed.extend(extra);
    assert!(changed.is_superset(extra));
    assert!(changed.is_superset(&equal));
    assert_eq!(original, equal);
    for id in [standalone, indexed] {
      assert!(results.try_get(&id, Some(&changed)).is_err());
      assert!(results.try_get(&id, Some(&equal)).is_ok());
    }
  }
  results.for_each_hash(&equal, [standalone, indexed], |_, _| {});
}

#[test]
fn overwriting_a_shared_runtime_keeps_the_other_runtime_until_removal() {
  let names = Arc::new(RuntimeNames::new());
  let main = RuntimeSpec::from_name(&names, "main");
  let worker = RuntimeSpec::from_name(&names, "worker");
  let mut results = CodeGenerationResults::new(names);
  let id = ModuleIdentifier::from("both");
  let original = result();
  results.insert(id, original.clone(), [bits(&main), bits(&worker)]);
  results.insert(id, updated_result(), [bits(&main)]);

  assert!(results.try_get(&id, None).is_err());
  assert!(ptr::eq(results.get_one(&id), results.get(&id, Some(&main))));
  assert_eq!(
    results.get_runtime_requirements(&id, Some(&main)),
    RuntimeGlobals::MODULE_ID
  );
  assert_eq!(
    results.get_runtime_requirements(&id, Some(&worker)),
    *original.runtime_requirements()
  );
  assert_eq!(results.modules().count(), 1);
  results.remove(&id);
  assert!(results.is_empty());
  results.insert(id, original, [bits(&worker)]);
  assert!(results.try_get(&id, Some(&main)).is_err());
}

#[test]
fn adding_a_third_runtime_preserves_exact_keys_and_value_order() {
  let names = Arc::new(RuntimeNames::new());
  let main = RuntimeSpec::from_name(&names, "main");
  let joined = RuntimeSpec::from_name(&names, "a_b");
  let pair = RuntimeSpec::from_names(&names, ["a", "b"]);
  let mut results = CodeGenerationResults::new(names);
  let id = ModuleIdentifier::from("common");
  let initial = result();
  results.insert(id, initial.clone(), [bits(&joined), bits(&main)]);
  assert!(results.try_get(&id, Some(&pair)).is_err());
  assert!(results.try_get(&id, None).is_ok());

  results.insert(id, updated_result(), [bits(&main)]);
  results.insert(id, initial.clone(), [bits(&pair)]);
  assert_order(&results, &id, [&joined, &main, &pair].into_iter());
  assert_eq!(
    results.get_one(&id).runtime_requirements(),
    initial.runtime_requirements()
  );
  assert_eq!(
    results.get_runtime_requirements(&id, Some(&main)),
    RuntimeGlobals::MODULE_ID
  );
  for runtime in [&joined, &pair] {
    assert_eq!(
      results.get(&id, Some(runtime)).runtime_requirements(),
      initial.runtime_requirements()
    );
  }
  assert!(results.try_get(&id, None).is_err());
  results.insert(id, initial, [bits(&main)]);
  assert!(results.try_get(&id, None).is_ok());
  assert!(results.remove(&id).is_some());
  assert!(results.is_empty());
}

#[test]
fn many_runtimes_preserve_order_and_uniqueness_when_overwritten() {
  let names = Arc::new(RuntimeNames::new());
  let mut runtimes = runtimes(&names, 80);
  runtimes.push(RuntimeSpec::from_names(&names, ["r0", "r79"]));
  let mut results = CodeGenerationResults::new(names);
  let [id, other, sparse] = ["common", "other", "sparse"].map(ModuleIdentifier::from);
  let value = result();
  // Register keys in a different order from their positions on the second module.
  results.insert(other, value.clone(), runtimes.iter().map(bits));
  // Add distant keys to an indexed row, leaving most registered keys absent.
  results.insert(sparse, value.clone(), runtimes[..12].iter().map(bits));
  results.insert(sparse, value.clone(), [bits(&runtimes[79])]);
  results.insert(sparse, value.clone(), [bits(&runtimes[70])]);
  for (i, runtime) in runtimes.iter().enumerate() {
    assert_eq!(
      results.try_get(&sparse, Some(runtime)).is_ok(),
      i < 12 || i == 70 || i == 79
    );
  }
  results.insert(id, value.clone(), runtimes.iter().rev().map(bits));
  results.remove(&other);
  let first = runtimes.last().expect("combined runtime");
  assert!(ptr::eq(
    results.get(&id, None),
    results.get(&id, Some(first))
  ));

  for runtime in [&runtimes[0], &runtimes[30], first] {
    results.insert(id, updated_result(), [bits(runtime)]);
    assert!(results.try_get(&id, None).is_err());
    assert_eq!(
      results.get_runtime_requirements(&id, Some(runtime)),
      RuntimeGlobals::MODULE_ID
    );
    assert!(ptr::eq(results.get_one(&id), results.get(&id, Some(first))));
    results.insert(id, value.clone(), [bits(runtime)]);
    assert!(results.try_get(&id, None).is_ok());
  }
  assert_order(&results, &id, runtimes.iter().rev());
  for runtime in &runtimes {
    results.for_each_hash(runtime, [id], |module, _| assert_eq!(module, id));
  }
}

#[test]
fn growing_an_indexed_module_preserves_overwrites_and_shared_keys() {
  let names = Arc::new(RuntimeNames::new());
  let runtimes = runtimes(&names, 257);
  let mut results = CodeGenerationResults::new(names);
  let [all, stable, other] = ["all", "stable", "other"].map(ModuleIdentifier::from);
  let original = result();
  let updated = updated_result();
  results.insert(all, original.clone(), runtimes.iter().map(bits));

  // Separate jobs grow the index repeatedly. Overwrite its first entry at
  // each growth boundary, then remove the module that introduced every key.
  let kept = runtimes.iter().step_by(4).rev().collect::<Vec<_>>();
  for (i, rt) in kept.iter().enumerate() {
    results.insert(stable, original.clone(), [bits(rt)]);
    if (i + 1).is_power_of_two() {
      results.insert(stable, updated.clone(), [bits(kept[0])]);
    }
  }
  results.remove(&all).expect("remove original keys");
  results.insert(
    other,
    original.clone(),
    kept.iter().rev().copied().map(bits),
  );
  assert_order(&results, &stable, kept.iter().copied());
  assert!(results.try_get(&stable, None).is_err());
  for (i, rt) in runtimes.iter().enumerate() {
    if i % 4 != 0 {
      assert!(results.try_get(&stable, Some(rt)).is_err());
      continue;
    }
    assert_eq!(
      results
        .get_runtime_requirements(&stable, Some(rt))
        .contains(RuntimeGlobals::MODULE_ID),
      rt == kept[0]
    );
    results.for_each_hash(rt, [stable, other], |_, _| {});
  }
  results.remove(&other).expect("remove second user");
  results.insert(stable, original, [bits(kept[0])]);
  assert!(ptr::eq(
    results.get(&stable, None),
    results.get_one(&stable)
  ));
}

#[test]
fn indexed_modules_share_heap_bitmaps_across_rebuilds() {
  let names = Arc::new(RuntimeNames::new());
  let workers = runtimes(&names, 80);
  let runtimes = (0..48)
    .map(|i| workers[79].union(&workers[i]))
    .collect::<Vec<_>>();
  let mut results = CodeGenerationResults::new(names);
  let [changing, stable, single] = ["changing", "stable", "single"].map(ModuleIdentifier::from);
  let value = result();
  results.insert(changing, value.clone(), runtimes[..24].iter().map(bits));
  // Keep every other key live when the first module disappears.
  results.insert(
    stable,
    value.clone(),
    runtimes[..24].iter().step_by(2).map(bits),
  );
  results.insert(single, value.clone(), [bits(&runtimes[0])]);
  for id in [stable, changing] {
    assert!(ptr::eq(
      first_key(&results, &id),
      first_key(&results, &single)
    ));
  }

  for round in 0..8 {
    results.remove(&changing).expect("previous result");
    let start = if round % 2 == 0 { 24 } else { 0 };
    let current = &runtimes[start..start + 24];
    results.insert(changing, value.clone(), current.iter().rev().map(bits));
    // Replacing an existing pair must not acquire another reference.
    results.insert(changing, value.clone(), [bits(&current[0])]);
    for (i, runtime) in runtimes.iter().enumerate() {
      assert_eq!(
        results.try_get(&stable, Some(runtime)).is_ok(),
        i < 24 && i % 2 == 0
      );
      assert_eq!(
        results.try_get(&changing, Some(runtime)).is_ok(),
        current.contains(runtime)
      );
    }
    results.for_each_hash(&runtimes[0], [single, stable], |_, _| {});
    results.for_each_hash(&current[0], [changing], |_, _| {});
  }
}

#[test]
fn removing_many_runtimes_keeps_sparse_shared_results_addressable() {
  let names = Arc::new(RuntimeNames::new());
  let runtimes = (0..256)
    .map(|i| RuntimeSpec::from_names(&names, ["shared", &format!("entry-{i}")]))
    .collect::<Vec<_>>();
  let [early, late, stable, single] =
    ["early", "late", "stable", "single"].map(ModuleIdentifier::from);
  let mut results = CodeGenerationResults::new(names);
  let value = result();
  results.insert(early, value.clone(), runtimes[..32].iter().map(bits));
  results.insert(late, value.clone(), runtimes[32..].iter().map(bits));
  // Keep an indexed row in reverse order and a single result sharing its last key.
  let survivors = runtimes[15..].iter().step_by(16).rev();
  results.insert(stable, value.clone(), survivors.clone().map(bits));
  results.insert(single, value.clone(), [bits(&runtimes[15])]);
  results.insert(stable, updated_result(), [bits(&runtimes[143])]);

  results.remove(&early).expect("first removal");
  assert!(results.remove(&early).is_none());
  results.remove(&late).expect("second removal");
  assert!(results.try_get(&stable, None).is_err());
  assert_order(&results, &stable, survivors.clone());
  for rt in survivors {
    let cell = results.get(&stable, Some(rt));
    assert_eq!(
      cell
        .runtime_requirements()
        .contains(RuntimeGlobals::MODULE_ID),
      rt == &runtimes[143]
    );
    results.for_each_hash(rt, [stable], |module, _| assert_eq!(module, stable));
  }

  // Grow the pool and shrink it again while other modules share its keys.
  results.insert(early, value.clone(), runtimes.iter().map(bits));
  for runtime in runtimes[15..].iter().step_by(16) {
    results.for_each_hash(runtime, [early, stable], |_, _| {});
  }
  results.remove(&early).expect("remove temporary row");
  assert_eq!(
    results.get_runtime_requirements(&stable, Some(&runtimes[143])),
    RuntimeGlobals::MODULE_ID
  );
  results.remove(&stable).expect("remove stable row");
  results.insert(early, value, runtimes.iter().take(12).map(bits));
  results.for_each_hash(&runtimes[15], [single], |_, _| {});
  assert!(results.try_get(&early, Some(&runtimes[15])).is_err());
  assert!(results.try_get(&single, Some(&runtimes[0])).is_err());
}

#[test]
fn shrinking_and_regrowing_the_pool_preserves_both_ends_of_the_key_range() {
  let names = Arc::new(RuntimeNames::new());
  let runtimes = runtimes(&names, 272);
  let mut results = CodeGenerationResults::new(names);
  let [main, workers, tail, extra] =
    ["main", "workers", "tail", "extra"].map(ModuleIdentifier::from);
  let value = result();
  results.insert(main, value.clone(), [bits(&runtimes[0])]);
  results.insert(workers, value.clone(), runtimes[1..257].iter().map(bits));
  results.insert(tail, value.clone(), runtimes[257..].iter().map(bits));
  results.remove(&workers).expect("remove workers");

  for _ in 0..3 {
    results.insert(extra, value.clone(), runtimes.iter().rev().map(bits));
    results.for_each_hash(&runtimes[0], [main, extra], |_, _| {});
    for rt in &runtimes[257..] {
      results.for_each_hash(rt, [extra, tail], |_, _| {});
    }
    results.remove(&extra).expect("remove temporary module");
    assert!(results.try_get(&tail, Some(&runtimes[0])).is_err());
    assert!(results.try_get(&main, Some(&runtimes[257])).is_err());
    results.for_each_hash(&runtimes[0], [main], |_, _| {});
    results.for_each_hash(&runtimes[257], [tail], |_, _| {});
  }
  results.remove(&tail).expect("remove tail");
  results.insert(workers, value, runtimes[1..].iter().map(bits));
  results.for_each_hash(&runtimes[0], [main], |_, _| {});
  assert!(results.try_get(&workers, Some(&runtimes[0])).is_err());
}
