use std::io::{self, BufWriter};

use rspack_core::rspack_sources::SourceMap;
use rspack_util::base64::StringEncoder;

const URL_PLACEHOLDER: &str = "[url]";
const DATA_URL_PREFIX: &str = "data:application/json;charset=utf-8;base64,";

pub(crate) fn source_map_data_url_size_hint(json_size: usize) -> usize {
  DATA_URL_PREFIX.len() + json_size.div_ceil(3) * 4
}

pub(crate) fn append_source_map_data_url(
  source_map: &SourceMap,
  json_size: usize,
  output: &mut String,
) -> io::Result<()> {
  output.push_str(DATA_URL_PREFIX);

  // Collect small writes from the JSON serializer so the encoder gets full blocks.
  let mut writer = BufWriter::with_capacity(json_size.min(8 * 1024), StringEncoder::new(output));
  source_map.write_json(&mut writer)?;
  writer
    .into_inner()
    .map_err(|error| error.into_error())?
    .finish();
  Ok(())
}

pub(crate) fn inline_source_map_comment(
  source_map: &SourceMap,
  template: &str,
) -> io::Result<String> {
  let Some((prefix, suffix)) = template.split_once(URL_PLACEHOLDER) else {
    return Ok(template.to_owned());
  };

  let json_size = source_map.json_size_hint();
  let mut comment = String::with_capacity(
    template.len() - URL_PLACEHOLDER.len() + source_map_data_url_size_hint(json_size),
  );
  comment.push_str(prefix);
  append_source_map_data_url(source_map, json_size, &mut comment)?;

  let url = prefix.len()..comment.len();
  for (index, part) in suffix.split(URL_PLACEHOLDER).enumerate() {
    if index != 0 {
      comment.extend_from_within(url.clone());
    }
    comment.push_str(part);
  }
  Ok(comment)
}
