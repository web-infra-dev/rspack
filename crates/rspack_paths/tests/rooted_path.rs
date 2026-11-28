use std::{
  collections::BTreeSet,
  hash::{BuildHasherDefault, Hash, Hasher},
  path::Path,
};

use rspack_paths::{
  IdentityHasher, InternedPath, OverlappingRootWarning, RootTable, RootTableError, RootedPath,
  RootedPathMap, RootedPathSet, Utf8PathBuf, validate_root_name,
};

fn same_allocation(a: &RootedPath, b: &RootedPath) -> bool {
  std::ptr::eq(a.as_encoded_bytes().as_ptr(), b.as_encoded_bytes().as_ptr())
}

#[test]
fn equal_rooted_paths_share_one_allocation() {
  let a = RootedPath::new_rooted("app", "src/index.js");
  let b = RootedPath::new_rooted("app", "src/./sub/../index.js");
  let c = RootedPath::new_rooted("app", "src/other.js");

  assert_eq!(a, b);
  assert!(same_allocation(&a, &b));
  assert_ne!(a, c);
  assert_eq!(a.root_name(), Some("app"));
  assert_eq!(a.relative_path(), Some("src/index.js"));
  assert_eq!(a.external_path(), None);
  assert_eq!(a.to_string(), "<app>/src/index.js");
}

#[test]
fn different_roots_with_same_relative_path_do_not_collide() {
  let a = RootedPath::new_rooted("app", "src/index.js");
  let b = RootedPath::new_rooted("pkg", "src/index.js");

  assert_ne!(a, b);
  assert!(!same_allocation(&a, &b));
  assert_eq!(a.to_string(), "<app>/src/index.js");
  assert_eq!(b.to_string(), "<pkg>/src/index.js");
}

#[test]
fn normalizes_relative_segments_and_root_display() {
  let root_self = RootedPath::new_rooted("app", "");
  let root_dot = RootedPath::new_rooted("app", ".");
  let nested = RootedPath::new_rooted("app", r"a\b/./c/../d.js");

  assert!(same_allocation(&root_self, &root_dot));
  assert_eq!(root_self.relative_path(), Some(""));
  assert_eq!(root_self.to_string(), "<app>");
  assert_eq!(nested.relative_path(), Some("a/b/d.js"));
  assert_eq!(nested.to_string(), "<app>/a/b/d.js");
}

#[test]
fn reinterning_freed_rooted_path_dedupes() {
  drop(RootedPath::new_rooted("app", "freed/path.js"));
  let a = RootedPath::new_rooted("app", "freed/path.js");
  let b = RootedPath::new_rooted("app", "freed/path.js");
  assert!(same_allocation(&a, &b));
}

#[test]
fn validate_root_name_rules() {
  assert!(validate_root_name("root"));
  assert!(validate_root_name("my-lib_1"));
  assert!(!validate_root_name(""));
  assert!(!validate_root_name("a/b"));
  assert!(!validate_root_name(r"a\b"));
  assert!(!validate_root_name("a\0b"));
  assert!(!validate_root_name("<a>"));
}

#[test]
#[should_panic]
fn new_rooted_rejects_empty_root_name() {
  let _ = RootedPath::new_rooted("", "src/index.js");
}

#[test]
#[should_panic]
fn new_rooted_rejects_slash_in_root_name() {
  let _ = RootedPath::new_rooted("a/b", "src/index.js");
}

#[test]
#[should_panic]
fn new_rooted_rejects_absolute_rel_path() {
  let _ = RootedPath::new_rooted("app", "/src/index.js");
}

#[test]
#[should_panic]
fn new_rooted_rejects_escaping_rel_path() {
  let _ = RootedPath::new_rooted("app", "a/../../escape.js");
}

#[test]
fn root_table_validation_errors() {
  let err = RootTable::new([("bad/name".to_string(), Utf8PathBuf::from("/tmp/app"))]).unwrap_err();
  assert_eq!(
    err,
    RootTableError::InvalidRootName {
      name: "bad/name".to_string()
    }
  );

  let err = RootTable::new([("app".to_string(), Utf8PathBuf::from("relative/path"))]).unwrap_err();
  assert_eq!(
    err,
    RootTableError::NonAbsoluteRootPath {
      name: "app".to_string(),
      path: "relative/path".to_string(),
    }
  );
}

#[test]
fn root_table_maps_inside_and_outside_roots_with_component_boundaries() {
  let dir = tempfile::tempdir().unwrap();
  let canonical_base = std::fs::canonicalize(dir.path()).unwrap();
  let app_dir = canonical_base.join("repo");
  let sibling_dir = canonical_base.join("repo-2");
  let ext_dir = canonical_base.join("external");
  std::fs::create_dir_all(app_dir.join("src")).unwrap();
  std::fs::create_dir_all(&sibling_dir).unwrap();
  std::fs::create_dir_all(&ext_dir).unwrap();

  let (table, warnings) = RootTable::new([(
    "app".to_string(),
    Utf8PathBuf::from_path_buf(app_dir.clone()).unwrap(),
  )])
  .unwrap();
  assert!(warnings.is_empty());
  assert_eq!(
    table.effective_root_names(),
    &BTreeSet::from(["app".to_string()])
  );

  let inside = RootedPath::new(&app_dir.join("src/a.js"), &table);
  assert!(inside.is_rooted());
  assert_eq!(inside.to_string(), "<app>/src/a.js");
  assert_eq!(
    table.from_rooted(&inside),
    InternedPath::from(app_dir.join("src/a.js"))
  );

  let root_itself = RootedPath::new(&app_dir, &table);
  assert_eq!(root_itself.to_string(), "<app>");
  assert_eq!(
    table.from_rooted(&root_itself),
    InternedPath::from(&app_dir)
  );

  let sibling_file = sibling_dir.join("a.js");
  let sibling_rooted = RootedPath::new(&sibling_file, &table);
  assert!(sibling_rooted.is_external());
  assert_eq!(
    sibling_rooted.external_path(),
    Some(sibling_file.to_str().unwrap())
  );

  let ext_file = ext_dir.join("dep.js");
  let ext_rooted = RootedPath::new(&ext_file, &table);
  assert!(ext_rooted.is_external());
  assert!(!ext_rooted.to_string().contains(".."));
  assert_eq!(
    table.from_rooted(&ext_rooted),
    InternedPath::from(&ext_file)
  );
}

#[test]
fn overlapping_roots_warn_and_keep_shortest_prefix() {
  let dir = tempfile::tempdir().unwrap();
  let canonical_base = std::fs::canonicalize(dir.path()).unwrap();
  let monorepo_dir = canonical_base.join("monorepo");
  let pkg_dir = monorepo_dir.join("packages/a");
  std::fs::create_dir_all(pkg_dir.join("src")).unwrap();

  let (table, warnings) = RootTable::new([
    (
      "pkgA".to_string(),
      Utf8PathBuf::from_path_buf(pkg_dir.clone()).unwrap(),
    ),
    (
      "monorepo".to_string(),
      Utf8PathBuf::from_path_buf(monorepo_dir.clone()).unwrap(),
    ),
  ])
  .unwrap();

  assert_eq!(
    warnings,
    vec![OverlappingRootWarning {
      dropped_name: "pkgA".to_string(),
      dropped_path: Utf8PathBuf::from_path_buf(pkg_dir.clone()).unwrap(),
      ancestor_name: "monorepo".to_string(),
      ancestor_path: Utf8PathBuf::from_path_buf(monorepo_dir).unwrap(),
    }]
  );
  assert_eq!(
    table.effective_root_names(),
    &BTreeSet::from(["monorepo".to_string()])
  );
  assert!(!table.contains_root("pkgA"));

  let pkg_file = RootedPath::new(&pkg_dir.join("src/index.ts"), &table);
  assert_eq!(pkg_file.root_name(), Some("monorepo"));
  assert_eq!(pkg_file.to_string(), "<monorepo>/packages/a/src/index.ts");
}

#[cfg(unix)]
#[test]
fn symlink_and_canonical_paths_map_to_same_rooted_path_and_restore_canonical() {
  let dir = tempfile::tempdir().unwrap();
  let canonical_base = std::fs::canonicalize(dir.path()).unwrap();
  let real_dir = canonical_base.join("real-app");
  let link_dir = canonical_base.join("link-app");
  std::fs::create_dir_all(real_dir.join("src")).unwrap();
  std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();

  let (table, warnings) = RootTable::new([(
    "app".to_string(),
    Utf8PathBuf::from_path_buf(link_dir.clone()).unwrap(),
  )])
  .unwrap();
  assert!(warnings.is_empty());

  let from_symlink = table.to_rooted_interned(&InternedPath::from(link_dir.join("src/app.ts")));
  let from_canonical = table.to_rooted_interned(&InternedPath::from(real_dir.join("src/app.ts")));

  assert_eq!(from_symlink, from_canonical);
  assert!(same_allocation(&from_symlink, &from_canonical));
  assert_eq!(from_symlink.to_string(), "<app>/src/app.ts");
  assert_eq!(
    table.from_rooted(&from_symlink),
    InternedPath::from(real_dir.join("src/app.ts"))
  );
}

#[test]
fn empty_root_table_uses_external_fast_path() {
  let table = RootTable::empty();
  assert!(table.is_empty());

  let raw = if cfg!(windows) {
    r"C:\workspace\src\main.rs"
  } else {
    "/workspace/src/main.rs"
  };
  let rooted = RootedPath::new(Path::new(raw), &table);
  assert!(rooted.is_external());
  assert_eq!(rooted.to_string(), raw);
  assert_eq!(table.from_rooted(&rooted), InternedPath::from(raw));
}

#[test]
#[should_panic(expected = "unknown root name `missing` in RootTable")]
fn from_rooted_panics_on_unknown_root() {
  let table = RootTable::empty();
  let path = RootedPath::new_rooted("missing", "src/index.js");
  let _ = table.from_rooted(&path);
}

#[test]
fn long_path_exceeding_stack_buffer_interns_and_displays() {
  let long_segment = "a".repeat(600);
  let p1 = RootedPath::new_rooted("app", &format!("{long_segment}/file.js"));
  let p2 = RootedPath::new_rooted("app", &format!("{long_segment}/file.js"));

  assert!(same_allocation(&p1, &p2));
  assert_eq!(p1.relative_path().unwrap().len(), 600 + "/file.js".len());
  assert_eq!(p1.to_string(), format!("<app>/{long_segment}/file.js"));
}

#[test]
fn identity_hashed_collections_work_with_precomputed_hash() {
  let mut set = RootedPathSet::with_hasher(BuildHasherDefault::default());
  let mut map = RootedPathMap::with_hasher(BuildHasherDefault::default());
  let p = RootedPath::new_rooted("app", "src/a.js");
  set.insert(p.clone());
  map.insert(p.clone(), 7u32);

  let mut hasher = IdentityHasher::default();
  p.hash(&mut hasher);
  assert_eq!(hasher.finish(), p.precomputed_hash());
  let normalized = RootedPath::new_rooted("app", "src/./a.js");
  assert!(set.contains(&normalized));
  assert_eq!(map.get(&normalized), Some(&7));
}

#[cfg(feature = "cacheable")]
#[test]
fn cacheable_roundtrip_relocates_across_root_tables_and_shares_bytes() {
  let dir = tempfile::tempdir().unwrap();
  let canonical_base = std::fs::canonicalize(dir.path()).unwrap();
  let root_a = canonical_base.join("dir-a");
  let root_b = canonical_base.join("deep/nested/dir-b");
  std::fs::create_dir_all(root_a.join("src")).unwrap();
  std::fs::create_dir_all(root_b.join("src")).unwrap();

  let (table_a, _) = RootTable::new([(
    "app".to_string(),
    Utf8PathBuf::from_path_buf(root_a.clone()).unwrap(),
  )])
  .unwrap();
  let (table_b, _) = RootTable::new([(
    "app".to_string(),
    Utf8PathBuf::from_path_buf(root_b.clone()).unwrap(),
  )])
  .unwrap();

  let path_a = RootedPath::new(&root_a.join("src/index.ts"), &table_a);
  let dup_payload = vec![path_a.clone(), path_a.clone(), path_a.clone()];
  let bytes = rspack_cacheable::to_bytes(&dup_payload, &()).unwrap();
  let single_bytes = rspack_cacheable::to_bytes(&path_a, &()).unwrap();

  // Pointer sharing avoids duplicating path bytes inside the archive.
  assert!(bytes.len() < single_bytes.len() * 2);

  let restored: Vec<RootedPath> = rspack_cacheable::from_bytes(&bytes, &()).unwrap();
  assert_eq!(restored, dup_payload);
  assert!(same_allocation(&restored[0], &path_a));
  assert!(same_allocation(&restored[0], &restored[1]));

  let resolved_on_b = table_b.from_rooted(&restored[0]);
  assert_eq!(
    resolved_on_b,
    InternedPath::from(root_b.join("src/index.ts"))
  );

  let mut map_a: RootedPathMap<u32> = RootedPathMap::default();
  map_a.insert(path_a.clone(), 42);
  let map_bytes = rspack_cacheable::to_bytes(&map_a, &()).unwrap();
  let restored_map: RootedPathMap<u32> = rspack_cacheable::from_bytes(&map_bytes, &()).unwrap();
  assert_eq!(restored_map.get(&path_a), Some(&42));
}
