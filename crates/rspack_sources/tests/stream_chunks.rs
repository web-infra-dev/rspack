use rspack_sources::{
  ConcatSource, MapOptions, Mapping, OriginalSource, ReplaceSource, Source, SourceMap,
  encode_mappings, m,
  stream_chunks::{GeneratedInfo, stream_chunks_default},
};

fn stream<'a>(text: &'a str, mappings: &[Mapping]) -> (Vec<(&'a str, Mapping)>, GeneratedInfo) {
  let map = SourceMap::new(
    encode_mappings(mappings.iter().copied()).into(),
    vec!["input.js".into()],
    vec![],
    vec![],
  );
  let mut chunks = Vec::new();
  let end = stream_chunks_default(
    &MapOptions::default(),
    text,
    Some(&map),
    &mut |chunk, mapping| {
      chunks.push((
        chunk.expect("non-final streams include text").as_str(),
        mapping,
      ));
    },
    &mut |_, _, _| {},
    &mut |_, _| {},
  );
  (chunks, end)
}

#[test]
fn whole_lines_and_unmapped_gaps_preserve_mapping_boundaries() {
  let (chunks, end) = stream(
    "a\r\nskipped\nab😀cd\nz",
    &[
      m!(1, 0, 0, 1, 0, -1),
      m!(3, 1, 0, 2, 0, -1),
      m!(3, 2, -1, -1, -1, -1),
      m!(3, 4, 0, 2, 1, -1),
    ],
  );
  assert_eq!(
    chunks,
    [
      ("a\r\n", m!(1, 0, 0, 1, 0, -1)),
      ("skipped\n", m!(2, 0, -1, -1, -1, -1)),
      ("a", m!(3, 0, -1, -1, -1, -1)),
      ("b", m!(3, 1, 0, 2, 0, -1)),
      ("😀", m!(3, 2, -1, -1, -1, -1)),
      ("cd\n", m!(3, 4, 0, 2, 1, -1)),
      ("z", m!(4, 0, -1, -1, -1, -1)),
    ]
  );
  assert_eq!((end.generated_line, end.generated_column), (4, 1));
}

#[test]
fn collapsed_utf16_columns_keep_only_generated_empty_spans() {
  let (chunks, end) = stream(
    "😀ab\n😀\n",
    &[
      m!(1, 0, 0, 1, 0, -1),
      m!(1, 1, 0, 1, 1, -1),
      m!(1, 2, 0, 1, 2, -1),
      m!(1, 2, 0, 1, 3, -1),
      m!(2, 1, 0, 2, 1, -1),
    ],
  );
  assert_eq!(
    chunks,
    [
      ("😀", m!(1, 1, 0, 1, 1, -1)),
      ("ab\n", m!(1, 2, 0, 1, 3, -1)),
      ("", m!(2, 0, -1, -1, -1, -1)),
      ("😀\n", m!(2, 1, 0, 2, 1, -1)),
    ]
  );
  assert_eq!((end.generated_line, end.generated_column), (3, 0));
}

#[test]
fn overlapping_edits_across_empty_and_multibyte_chunks() {
  let inner = ConcatSource::new(
    ["ab", "", "🦀", "cd", "ef", "", "gh"].map(|text| OriginalSource::new(text, "input.js")),
  );
  let mut source = ReplaceSource::new(inner);
  source.replace_str(1, 7, "X");
  source.replace_str(2, 8, "Y");
  source.replace_str(8, 9, "Z");
  source.replace_str(11, 12, "!");

  let mut chunks = Vec::new();
  source.rope(&mut |chunk| chunks.push(chunk));
  assert_eq!(chunks, ["a", "X", "Y", "Z", "f", "g", "!"]);
}
