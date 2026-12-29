use rspack_cacheable::{enable_cacheable as cacheable, from_bytes, to_bytes, with::AsPreset};
use rspack_sources::{
  BoxSource, RawBufferSource, RawStringSource, ReplaceSource, SourceExt, SourceMap,
  SourceMapSource, WithoutOriginalOptions, cacheable::SourceMapInput,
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
  let original = ReplaceSource::new(original.boxed());
  let input = SourceMapInput::new(&original, true).unwrap();
  let indices = input.content_indices(&map).unwrap();
  let bytes = to_bytes(&Data(original.boxed()), &()).unwrap();
  let restored: Data = from_bytes(&bytes, &()).unwrap();
  let input = SourceMapInput::new(restored.0.as_ref(), true).unwrap();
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

#[test]
fn large_code_and_mappings_share_the_validated_archive() {
  use rspack_cacheable::{
    rkyv::{Deserialize, util::AlignedVec},
    with::{As, AsSharedStr},
    with_owned_archive,
  };
  use rspack_sources::cacheable::{BytesStr, CacheableSourceMap};

  #[cacheable]
  struct Entry {
    #[cacheable(with=AsSharedStr)]
    code: BytesStr,
    #[cacheable(with=As<CacheableSourceMap<AsSharedStr>>)]
    map: SourceMap,
  }

  let original = Entry {
    code: "é".repeat(4096).into(),
    map: SourceMap::new(
      "AAAA;".repeat(1600).into(),
      vec!["src.js".into()],
      vec![],
      vec![],
    ),
  };
  let mut bytes = AlignedVec::<16>::new();
  bytes.extend_from_slice(&to_bytes(&original, &()).unwrap());
  let range = bytes.as_ptr_range();
  let restored: Entry =
    with_owned_archive::<Entry, _>(bytes, &(), Deserialize::deserialize).unwrap();
  assert!(range.contains(&restored.code.as_ptr()));
  assert!(range.contains(&restored.map.mappings().as_ptr()));
  assert!(!range.contains(&restored.map.sources()[0].as_ptr()));
  assert_eq!(restored.code, original.code);
  assert_eq!(restored.map, original.map);

  // A small field must not keep a much larger archive alive on its own.
  for (len, segments) in [(2048, 1000), (4096, 4000)] {
    let entry = Entry {
      code: "x".repeat(len).into(),
      map: SourceMap::new("AAAA;".repeat(segments).into(), vec![], vec![], vec![]),
    };
    let mut bytes = AlignedVec::<16>::new();
    bytes.extend_from_slice(&to_bytes(&entry, &()).unwrap());
    let range = bytes.as_ptr_range();
    let restored: Entry =
      with_owned_archive::<Entry, _>(bytes, &(), Deserialize::deserialize).unwrap();
    assert!(!range.contains(&restored.code.as_ptr()));
    assert!(range.contains(&restored.map.mappings().as_ptr()));
    assert_eq!(restored.code, entry.code);
  }

  let mut invalid = to_bytes(&original, &()).unwrap();
  let offset = invalid
    .windows(2)
    .position(|w| w == "é".as_bytes())
    .unwrap();
  invalid[offset] = 0xff;
  assert!(with_owned_archive::<Entry, _>(invalid, &(), |_, _| Ok(())).is_err());

  // The aligned copy must outlive the decoder, too.
  struct Unaligned(AlignedVec<16>);
  impl AsRef<[u8]> for Unaligned {
    fn as_ref(&self) -> &[u8] {
      &self.0[1..]
    }
  }
  let mut bytes = AlignedVec::<16>::new();
  bytes.push(0);
  bytes.extend_from_slice(&to_bytes(&original, &()).unwrap());
  let restored: Entry =
    with_owned_archive::<Entry, _>(Unaligned(bytes), &(), Deserialize::deserialize).unwrap();
  assert_eq!(restored.code, original.code);
  assert_eq!(restored.map, original.map);
}
