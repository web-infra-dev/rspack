use std::fs;

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::testing::LinkResolver;

#[test]
fn treats_path_below_regular_file_as_no_link() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let a_file = root.join("a-file");
  fs::write(&a_file, "file").expect("write regular file");

  let target = InternedPath::from(a_file.join("below"));
  let resolved = LinkResolver::default().resolve(&target);
  assert_eq!(resolved.as_ref(), &[target]);
}

#[cfg(unix)]
mod unix_link_resolver_tests {
  use std::{fs, os::unix::fs::symlink};

  use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
  use rspack_util::{fx_hash::FxHashSet, sort::SortExt};
  use rspack_watcher::testing::LinkResolver;

  fn assert_no_duplicates(items: &[InternedPath]) {
    let unique: FxHashSet<&InternedPath> = items.iter().collect();
    assert_eq!(unique.len(), items.len(), "duplicate entries: {items:?}");
  }

  fn sorted_paths(items: &[InternedPath]) -> Vec<InternedPath> {
    let mut out = items.to_vec();
    out.sort_insertion_by(|a, b| a.as_path().cmp(b.as_path()));
    out
  }

  fn canonical(path: &Path) -> InternedPath {
    InternedPath::from(
      path
        .as_std_path()
        .canonicalize()
        .expect("canonicalize path")
        .assert_utf8(),
    )
  }

  #[test]
  fn resolves_parent_dir_after_symlink_on_unix() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    fs::create_dir_all(root.join("real/deep")).expect("create real/deep");
    fs::create_dir_all(root.join("w")).expect("create w");

    let real_f = root.join("real/f");
    let decoy_f = root.join("w/f");
    fs::write(&real_f, "real").expect("write real/f");
    fs::write(&decoy_f, "decoy").expect("write w/f");

    let sub = root.join("w/sub");
    symlink("../real/deep", &sub).expect("symlink w/sub");
    let link = root.join("w/link");
    symlink("sub/../f", &link).expect("symlink w/link");

    let resolved = LinkResolver::default().resolve(&InternedPath::from(link.clone()));
    assert_no_duplicates(&resolved);
    assert_eq!(resolved[0], canonical(&link));
    assert_eq!(resolved[0], InternedPath::from(real_f));
    assert!(
      resolved.contains(&InternedPath::from(sub)),
      "missing intermediate hop w/sub: {resolved:?}"
    );
    assert!(
      resolved.contains(&InternedPath::from(link)),
      "missing w/link hop: {resolved:?}"
    );
    assert!(
      !resolved.contains(&InternedPath::from(decoy_f)),
      "must not touch lexical w/f: {resolved:?}"
    );
  }

  #[test]
  fn stops_at_symlink_loop_without_duplicates() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let loop_a = root.join("loop-a");
    let loop_b = root.join("loop-b");
    symlink("loop-b", &loop_a).expect("symlink loop-a");
    symlink("loop-a", &loop_b).expect("symlink loop-b");

    let resolved = LinkResolver::default().resolve(&InternedPath::from(loop_a.clone()));
    assert_no_duplicates(&resolved);
    assert!(resolved.contains(&InternedPath::from(loop_a)));
    assert!(resolved.contains(&InternedPath::from(loop_b)));
  }

  #[test]
  fn keeps_loop_entry_for_path_below_symlink_loop() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let loop_a = root.join("loop-a");
    let loop_b = root.join("loop-b");
    symlink("loop-b", &loop_a).expect("symlink loop-a");
    symlink("loop-a", &loop_b).expect("symlink loop-b");

    let x = InternedPath::from(loop_a.join("x"));
    let y = InternedPath::from(loop_a.join("x/y"));
    let expected_hops = sorted_paths(&[InternedPath::from(loop_a), InternedPath::from(loop_b)]);

    let mut resolver = LinkResolver::default();
    let resolved_x = resolver.resolve(&x);
    assert_eq!(resolved_x[0], x);
    assert_no_duplicates(&resolved_x);
    assert_eq!(sorted_paths(&resolved_x[1..]), expected_hops);

    let resolved_y = resolver.resolve(&y);
    assert_eq!(resolved_y[0], y);
    assert_no_duplicates(&resolved_y);
    assert_eq!(sorted_paths(&resolved_y[1..]), expected_hops);
    assert!(
      !resolved_y[1..].contains(&x),
      "non-symlink child must not be recorded as a hop: {resolved_y:?}"
    );
  }

  #[test]
  fn does_not_cache_incomplete_results_inside_symlink_loop() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let cyc_a = root.join("cyc-a");
    let cyc_b = root.join("cyc-b");
    let cyc_c = root.join("cyc-c");
    symlink("cyc-b", &cyc_a).expect("symlink cyc-a");
    symlink("cyc-c", &cyc_b).expect("symlink cyc-b");
    symlink("cyc-a", &cyc_c).expect("symlink cyc-c");

    let mut resolver = LinkResolver::default();
    let _ = resolver.resolve(&InternedPath::from(cyc_a.clone()));
    let resolved_c = resolver.resolve(&InternedPath::from(cyc_c.clone()));
    assert_no_duplicates(&resolved_c);
    for path in [&cyc_a, &cyc_b, &cyc_c] {
      assert!(
        resolved_c.contains(&InternedPath::from(path.clone())),
        "missing {path:?} in cached-safe cycle result: {resolved_c:?}"
      );
    }
  }

  #[test]
  fn resolves_two_hop_and_dangling_symlink_chains() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    fs::create_dir_all(root.join("src")).expect("create src");
    fs::create_dir_all(root.join("vendor/pkg_v1")).expect("create vendor/pkg_v1");
    fs::create_dir_all(root.join("store")).expect("create store");

    let real = root.join("store/real.js");
    fs::write(&real, "ok").expect("write real.js");
    let hop2 = root.join("vendor/pkg_v1/entry.js");
    symlink(&real, &hop2).expect("symlink hop2");
    let hop1 = root.join("src/link_dir");
    symlink(root.join("vendor/pkg_v1"), &hop1).expect("symlink hop1");

    let mut resolver = LinkResolver::default();
    let two_hop = resolver.resolve(&InternedPath::from(hop1.join("entry.js")));
    assert_no_duplicates(&two_hop);
    assert_eq!(two_hop[0], InternedPath::from(real));
    assert_eq!(
      sorted_paths(&two_hop[1..]),
      sorted_paths(&[InternedPath::from(hop1), InternedPath::from(hop2)])
    );

    let dangling = root.join("dangling");
    let missing_target = root.join("missing_target.js");
    symlink(&missing_target, &dangling).expect("symlink dangling");
    let dangling_res = resolver.resolve(&InternedPath::from(dangling.clone()));
    assert_eq!(
      dangling_res.as_ref(),
      &[
        InternedPath::from(missing_target),
        InternedPath::from(dangling)
      ]
    );
  }

  #[test]
  fn resolves_symlink_above_deeply_nested_directories() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();

    let real = root.join("real");
    let link = root.join("link");
    let mut nested = real.clone();
    let mut logical = link.clone();
    for depth in 1..=70 {
      let dir = format!("d{depth:02}");
      nested = nested.join(&dir);
      logical = logical.join(&dir);
    }
    fs::create_dir_all(&nested).expect("create deeply nested real dirs");
    let real_file = nested.join("file.js");
    fs::write(&real_file, "ok").expect("write nested file.js");
    symlink(&real, &link).expect("symlink link -> real");

    let logical_file = InternedPath::from(logical.join("file.js"));
    let expected = [InternedPath::from(real_file), InternedPath::from(link)];

    let mut resolver = LinkResolver::default();
    let first = resolver.resolve(&logical_file);
    assert_no_duplicates(&first);
    assert_eq!(first.as_ref(), &expected);

    let second = resolver.resolve(&logical_file);
    assert_no_duplicates(&second);
    assert_eq!(second.as_ref(), &expected);
  }

  #[test]
  fn loop_resolution_is_independent_of_cache_and_input_order() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();

    let loop_a = root.join("loop-a");
    let loop_b = root.join("loop-b");
    let lead_in = root.join("lead-in");
    let self_loop = root.join("self-loop");
    let plain_dir = root.join("plain");
    fs::create_dir(&plain_dir).expect("mkdir plain");
    let plain_file = plain_dir.join("file.js");
    fs::write(&plain_file, "ok").expect("write plain file");

    symlink("loop-b", &loop_a).expect("symlink loop-a");
    symlink("loop-a", &loop_b).expect("symlink loop-b");
    symlink("loop-a", &lead_in).expect("symlink lead-in");
    symlink("self-loop", &self_loop).expect("symlink self-loop");

    let cases: Vec<(InternedPath, InternedPath, Vec<InternedPath>)> = vec![
      (
        InternedPath::from(loop_a.clone()),
        InternedPath::from(loop_a.join("x")),
        sorted_paths(&[
          InternedPath::from(loop_a.clone()),
          InternedPath::from(loop_b.clone()),
        ]),
      ),
      (
        InternedPath::from(lead_in.clone()),
        InternedPath::from(lead_in.join("x")),
        sorted_paths(&[
          InternedPath::from(loop_a),
          InternedPath::from(loop_b),
          InternedPath::from(lead_in),
        ]),
      ),
      (
        InternedPath::from(self_loop.clone()),
        InternedPath::from(self_loop.join("x")),
        vec![InternedPath::from(self_loop.clone())],
      ),
    ];

    for (entry, child, expected_hops) in cases {
      // Order 1: resolve loop entry first (populates cache), then child below loop.
      let mut r1 = LinkResolver::default();
      let entry_first = r1.resolve(&entry);
      let child_after = r1.resolve(&child);

      // Order 2: resolve child below loop first, then loop entry.
      let mut r2 = LinkResolver::default();
      let child_first = r2.resolve(&child);
      let entry_after = r2.resolve(&entry);

      assert_no_duplicates(&entry_first);
      assert_no_duplicates(&child_after);
      assert_no_duplicates(&child_first);
      assert_no_duplicates(&entry_after);

      assert_eq!(entry_first[0], entry_after[0]);
      assert_eq!(
        sorted_paths(&entry_first[1..]),
        sorted_paths(&entry_after[1..])
      );
      assert_eq!(child_after[0], child_first[0]);
      assert_eq!(sorted_paths(&child_after[1..]), expected_hops);
      assert_eq!(sorted_paths(&child_first[1..]), expected_hops);

      // An unrelated regular path resolved by the same instance stays unaffected.
      let plain_res = r1.resolve(&InternedPath::from(plain_file.clone()));
      assert_eq!(
        plain_res.as_ref(),
        &[InternedPath::from(plain_file.clone())]
      );
    }
  }
}
