use std::io::{self, BufWriter};

use base64::{
  DecodeSliceError,
  engine::{
    DecodeMetadata, Engine, GeneralPurpose, GeneralPurposeConfig, general_purpose::STANDARD,
  },
  write::EncoderStringWriter,
};
use base64_simd::{AsOut, STANDARD_NO_PAD};
use rspack_core::rspack_sources::SourceMap;

const URL_PLACEHOLDER: &str = "[url]";
const DATA_URL_PREFIX: &str = "data:application/json;charset=utf-8;base64,";

struct SimdBase64;

impl Engine for SimdBase64 {
  type Config = GeneralPurposeConfig;
  type DecodeEstimate = <GeneralPurpose as Engine>::DecodeEstimate;

  fn internal_encode(&self, input: &[u8], output: &mut [u8]) -> usize {
    // The writer adds padding when it finishes the final input group.
    STANDARD_NO_PAD.encode(input, output.as_out()).len()
  }

  fn internal_decoded_len_estimate(&self, input_len: usize) -> Self::DecodeEstimate {
    STANDARD.internal_decoded_len_estimate(input_len)
  }

  fn internal_decode(
    &self,
    input: &[u8],
    output: &mut [u8],
    estimate: Self::DecodeEstimate,
  ) -> Result<DecodeMetadata, DecodeSliceError> {
    STANDARD.internal_decode(input, output, estimate)
  }

  fn padding(&self) -> base64::alphabet::Symbol {
    STANDARD.padding()
  }

  fn config(&self) -> &Self::Config {
    STANDARD.config()
  }
}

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
  let encoder = EncoderStringWriter::from_consumer(output, &SimdBase64);
  let mut writer = BufWriter::with_capacity(json_size.min(8 * 1024), encoder);
  // Share the streaming JSON serializer with external source maps.
  source_map.write_json(&mut writer as &mut dyn io::Write)?;
  let encoder = writer.into_inner().map_err(|error| error.into_error())?;
  encoder.into_inner();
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
