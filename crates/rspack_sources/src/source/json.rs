use super::{SourceMap, is_all_none};

fn write_array<T>(out: &mut Vec<u8>, items: &[T], mut write_item: impl FnMut(&mut Vec<u8>, &T)) {
  out.push(b'[');
  for (index, item) in items.iter().enumerate() {
    if index != 0 {
      out.push(b',');
    }
    write_item(out, item);
  }
  out.push(b']');
}

impl SourceMap {
  /// Generate a source map as a JSON string.
  pub fn to_json(&self) -> String {
    let mut out = Vec::with_capacity(self.json_size_hint());
    let mut number = itoa::Buffer::new();
    out.extend_from_slice(b"{\"version\":");
    out.extend_from_slice(number.format(self.version).as_bytes());
    if let Some(file) = &self.file {
      out.extend_from_slice(b",\"file\":");
      json_escape_simd::escape_into(file, &mut out);
    }
    out.extend_from_slice(b",\"sources\":");
    write_array(&mut out, self.sources(), |out, source| {
      json_escape_simd::escape_into(source, out);
    });
    if !is_all_none(&self.sources_content) {
      out.extend_from_slice(b",\"sourcesContent\":");
      write_array(&mut out, self.sources_content(), |out, content| {
        if let Some(content) = content {
          json_escape_simd::escape_into(content, out);
        } else {
          out.extend_from_slice(b"null");
        }
      });
    }
    out.extend_from_slice(b",\"names\":");
    write_array(&mut out, self.names(), |out, name| {
      json_escape_simd::escape_into(name, out);
    });
    out.extend_from_slice(b",\"mappings\":");
    json_escape_simd::escape_into(self.mappings(), &mut out);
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
      write_array(&mut out, ignore_list, |out, index| {
        out.extend_from_slice(number.format(*index).as_bytes());
      });
    }
    out.push(b'}');
    // SAFETY: The field literals and numbers are ASCII, and escape_into writes valid UTF-8 JSON.
    #[allow(unsafe_code)]
    unsafe {
      String::from_utf8_unchecked(out)
    }
  }
}
