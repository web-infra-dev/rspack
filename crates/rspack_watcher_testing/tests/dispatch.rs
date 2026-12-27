use rspack_paths::InternedPath;
use rspack_watcher::{
  FsEventKind::{Change, Create, Remove},
  testing::DirectoryAnalyzer,
};

#[test]
fn a_dispatch_preserves_raw_transitions_and_keeps_the_last_dependency_event() {
  let analyzer = DirectoryAnalyzer::default();
  let path = InternedPath::from("index.js");

  for (input, raw, last) in [
    (&[Remove, Change][..], &[Remove, Change][..], Change),
    (&[Change, Remove], &[Change, Remove], Remove),
    (&[Change, Change], &[Change], Change),
    (&[Remove, Change, Remove], &[Remove, Change, Remove], Remove),
    (&[Remove, Create, Change], &[Remove, Create], Change),
  ] {
    let entries = |kinds: &[_]| {
      kinds
        .iter()
        .map(|&kind| (path.clone(), kind))
        .collect::<Vec<_>>()
    };
    let batch = analyzer
      .dispatch_logical_entries(entries(input))
      .expect("nonempty dispatch");
    assert_eq!(batch.raw, entries(raw), "raw events for {input:?}");
    assert_eq!(
      batch.dependencies,
      entries(&[last]),
      "dependencies for {input:?}"
    );
  }
}

#[test]
fn interleaved_paths_are_batched_independently() {
  let analyzer = DirectoryAnalyzer::default();
  let a = InternedPath::from("a.js");
  let b = InternedPath::from("b.js");
  let batch = analyzer
    .dispatch_logical_entries(vec![
      (a.clone(), Remove),
      (b.clone(), Change),
      (a.clone(), Remove),
      (b.clone(), Remove),
      (a.clone(), Change),
    ])
    .expect("nonempty dispatch");
  assert_eq!(
    batch.raw,
    [
      (a.clone(), Remove),
      (b.clone(), Change),
      (b.clone(), Remove),
      (a.clone(), Change),
    ]
  );
  assert_eq!(batch.dependencies, [(a, Change), (b, Remove)]);
}
