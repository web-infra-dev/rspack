use rspack_cacheable::{enable_cacheable as cacheable, from_bytes, to_bytes, with::AsPreset};
use rspack_sources::{
  BoxSource, CachedSource, RawBufferSource, RawStringSource, ReplaceSource, SourceExt, SourceMap,
  SourceMapSource, WithoutOriginalOptions,
  cacheable::{CacheableSource, SourceMapInput, to_cacheable},
};

#[cacheable]
#[derive(Debug)]
struct Data(#[cacheable(with=AsPreset)] BoxSource);

#[test]
fn test_rspack_source() {
  fn test_data(data: Data) {
    let bytes = to_bytes(&data, &()).unwrap();
    let new_data: Data = from_bytes(&bytes, &()).unwrap();
    assert_eq!(data.0.buffer(), new_data.0.buffer());
    assert_eq!(
      data.0.map(&Default::default()),
      new_data.0.map(&Default::default())
    );
  }

  test_data(Data(RawBufferSource::from("123".as_bytes()).boxed()));
  test_data(Data(RawStringSource::from_static("123").boxed()));
  test_data(Data(
    SourceMapSource::new(WithoutOriginalOptions {
      value: "generated",
      name: "out.js",
      source_map: SourceMap::from_json(
        r#"{"version":3,"sources":["a"],"sourcesContent":[null],"names":[],"mappings":"AAAA"}"#
          .into(),
      )
      .unwrap(),
    })
    .boxed(),
  ));
}

#[test]
fn source_content_indices_round_trip() {
  let map = SourceMap::from_json(
    r#"{"version":3,"sources":["a","b","c"],"sourcesContent":[null,"","original"],"names":[],"mappings":"AAAA"}"#.into(),
  )
  .unwrap();
  let original = SourceMapSource::new(WithoutOriginalOptions {
    value: "generated",
    name: "out.js",
    source_map: map.clone(),
  });
  let original = CachedSource::new(ReplaceSource::new(original.boxed()));
  let input = SourceMapInput::new(&original, true).unwrap();
  let hash = input.hash;
  let indices = input.content_indices(&map).unwrap();
  let bytes = to_bytes(&Data(original.boxed()), &()).unwrap();
  let restored: Data = from_bytes(&bytes, &()).unwrap();
  // Check before the first lookup, which would populate a missing hash lazily.
  assert!(matches!(
    to_cacheable(restored.0.as_ref()),
    CacheableSource::Cached { hash: Some(_), .. }
  ));
  let input = SourceMapInput::new(restored.0.as_ref(), true).unwrap();
  assert_eq!(input.hash, hash);
  let mut restored_map = map.clone();
  restored_map.set_sources_content(Vec::new());
  input.restore_contents(&mut restored_map, &indices).unwrap();
  assert_eq!(restored_map, map);
  let input_map = restored.0.map(&Default::default()).unwrap();
  assert_eq!(
    restored_map.get_source_content(2).unwrap().as_ptr(),
    input_map.get_source_content(2).unwrap().as_ptr(),
  );
  assert!(input.restore_contents(&mut restored_map, &[100]).is_none());
}
