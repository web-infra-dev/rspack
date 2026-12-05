//! Buffered JSON serialization for source maps.

use bytes_str::BytesStr;

use super::{MappingStorage, SourceMap, is_all_none};

impl SourceMap {
  /// Generate a source map as a JSON string.
  pub fn to_json(&self) -> String {
    fn array<T>(out: &mut Vec<u8>, items: &[T], mut write: impl FnMut(&mut Vec<u8>, &T)) {
      out.push(b'[');
      for (index, item) in items.iter().enumerate() {
        if index != 0 {
          out.push(b',');
        }
        write(out, item);
      }
      out.push(b']');
    }

    fn content_items(out: &mut Vec<u8>, items: &[Option<BytesStr>], leading_comma: bool) {
      for (index, item) in items.iter().enumerate() {
        if index != 0 || leading_comma {
          out.push(b',');
        }
        match item {
          Some(text) => json_escape_simd::escape_into(text, out),
          None => out.extend_from_slice(b"null"),
        }
      }
    }

    // Bound the temporary buffer. A source larger than a partition goes
    // directly to the output.
    const PARTITION: usize = 1024 * 1024;
    fn partition(contents: &[Option<BytesStr>]) -> usize {
      let mut bytes = 0;
      for (index, content) in contents.iter().enumerate() {
        bytes += content.as_ref().map_or(4, |text| text.len()) + 3;
        if bytes >= PARTITION {
          return index + 1;
        }
      }
      contents.len()
    }

    let size_hint = self.json_size_hint();
    let mut out = Vec::with_capacity(size_hint);
    let mut number = itoa::Buffer::new();
    out.extend_from_slice(b"{\"version\":");
    out.extend_from_slice(number.format(self.version).as_bytes());
    if let Some(file) = &self.file {
      out.extend_from_slice(b",\"file\":");
      json_escape_simd::escape_into(file, &mut out);
    }
    out.extend_from_slice(b",\"sources\":");
    let write_sources = |out: &mut Vec<u8>| {
      array(out, self.sources(), |out, item| {
        json_escape_simd::escape_into(item, out)
      });
    };
    let mut contents = self.sources_content();
    let has_contents = !is_all_none(&self.sources_content);
    if has_contents
      && matches!(&self.mappings.0, MappingStorage::EncodedVlq(_))
      && contents.len() >= 4096
      && size_hint >= 8 * PARTITION
      && rayon::current_num_threads() > 1
    {
      let mut scratch = Vec::with_capacity(PARTITION + PARTITION / 2);
      let (prefix, rest) = contents.split_at(partition(contents));
      if prefix
        .last()
        .and_then(Option::as_ref)
        .is_some_and(|text| text.len() >= PARTITION / 4)
      {
        write_sources(&mut out);
        out.extend_from_slice(b",\"sourcesContent\":[");
        content_items(&mut out, prefix, false);
      } else {
        rayon::join(
          || write_sources(&mut out),
          || content_items(&mut scratch, prefix, false),
        );
        out.extend_from_slice(b",\"sourcesContent\":[");
        out.extend_from_slice(&scratch);
        scratch.clear();
      }
      contents = rest;
      while !contents.is_empty() {
        let (first, rest) = contents.split_at(partition(contents));
        let (second, remaining) = rest.split_at(partition(rest));
        if second.is_empty()
          || second
            .last()
            .and_then(Option::as_ref)
            .is_some_and(|text| text.len() >= PARTITION / 4)
        {
          content_items(&mut out, first, true);
          content_items(&mut out, second, true);
        } else {
          rayon::join(
            || content_items(&mut out, first, true),
            || content_items(&mut scratch, second, true),
          );
          out.extend_from_slice(&scratch);
          scratch.clear();
        }
        contents = remaining;
      }
      out.push(b']');
    } else {
      write_sources(&mut out);
      if has_contents {
        out.extend_from_slice(b",\"sourcesContent\":[");
        content_items(&mut out, contents, false);
        out.push(b']');
      }
    }
    out.extend_from_slice(b",\"names\":");
    array(&mut out, self.names(), |out, item| {
      json_escape_simd::escape_into(item, out)
    });
    out.extend_from_slice(b",\"mappings\":");
    if matches!(&self.mappings.0, MappingStorage::Encoded(_)) {
      json_escape_simd::escape_into(self.mappings(), &mut out);
    } else {
      // Encoder output only contains base64 digits and mapping separators.
      // Writing it directly also avoids reserving escape space for this large field.
      out.push(b'"');
      out.extend_from_slice(self.mappings().as_bytes());
      out.push(b'"');
    }
    if let Some(source_root) = self.source_root() {
      out.extend_from_slice(b",\"sourceRoot\":");
      json_escape_simd::escape_into(source_root, &mut out);
    }
    if let Some(debug_id) = self.get_debug_id() {
      out.extend_from_slice(b",\"debugId\":");
      json_escape_simd::escape_into(debug_id, &mut out);
    }
    if let Some(ignore_list) = self.ignore_list() {
      out.extend_from_slice(b",\"ignoreList\":");
      array(&mut out, ignore_list, |out, index| {
        out.extend_from_slice(number.format(*index).as_bytes());
      });
    }
    out.push(b'}');
    // SAFETY: field literals are ASCII and escape_into writes valid UTF-8
    // JSON for every string field.
    #[allow(unsafe_code)]
    unsafe {
      String::from_utf8_unchecked(out)
    }
  }
}
