use std::io::{self, Write};

use bytes::Bytes;
use bytes_str::BytesStr;
use simd_json::{BorrowedValue, ErrorType, prelude::*};
use triomphe::ThinArc;

use crate::{
  Result, SourceMap,
  source_map::{is_all_none, shared_slice},
};

mod fragments;

pub use fragments::SourceMapJson;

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
  /// Create a source map, sharing decoded strings in the input allocation.
  pub fn from_bytes(mut bytes: Vec<u8>) -> Result<Self> {
    #[allow(unsafe_code)]
    // SAFETY: The slice exclusively borrows this Vec's allocation during parsing.
    // Its lifetime is deliberately independent of the Vec header, so the Vec can
    // subsequently move into Bytes::from_owner without moving its allocation.
    // After parsing, only immutable string views remain. The buffer is never
    // mutated again, and `parsed` drops the tape before its owner on both return
    // and unwind. Only independently owning BytesStr slices leave this function.
    let input = unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr(), bytes.len()) };
    let tape = simd_json::to_tape(input)?;
    // Keep from_owner: Bytes::from(Vec) may convert to Box<[u8]>, invalidating the
    // tape's references even if the allocation's address does not change.
    let parsed = (tape, Bytes::from_owner(bytes));
    let value = parsed.0.as_value();
    let object = value
      .as_object()
      .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedMap))?;
    let mut raw_fields = [None; 8];
    let mut duplicate = false;
    for (key, value) in object.iter() {
      let index = match key {
        "mappings" => 0,
        "file" => 1,
        "sources" => 2,
        "sourcesContent" => 3,
        "names" => 4,
        "sourceRoot" => 5,
        "debugId" => 6,
        "ignoreList" => 7,
        _ => continue,
      };
      duplicate |= raw_fields[index].replace(value).is_some();
    }
    if duplicate {
      // Preserve the DOM parser's feature-dependent duplicate-key behavior.
      let value = simd_json::value::lazy::Value::from_tape(value).into_value();
      deserialize_source_map(&value, &parsed.1)
    } else {
      deserialize_source_map_tape(raw_fields, &parsed.1)
    }
  }

  /// Create a source map from a JSON string, reusing its allocation.
  pub fn from_json(json: String) -> Result<Self> {
    Self::from_bytes(json.into_bytes())
  }

  /// Estimate the JSON string size for pre-allocation.
  ///
  /// This estimation aims to be accurate in ~90% of cases to avoid reallocation.
  /// The formula accounts for:
  /// - Fixed overhead: `{"version":3,"sources":[],"names":[],"mappings":""}`
  /// - Per-field and per-element lengths, including commas and quotes
  /// - Extra escaping overhead for `sourcesContent` and a ~10% overall safety margin
  #[inline]
  pub fn json_size_hint(&self) -> usize {
    // Base structure overhead:
    // {"version":3,"sources":[],"sourcesContent":[],"names":[],"mappings":""}
    // ≈ 70 bytes base + optional fields
    let mut size: usize = 70;

    // file field: "file":"...",
    if let Some(file) = &self.file {
      size += 9 + file.len(); // "file":"", + content
    }

    // sources array: each element needs quotes + comma + potential escaping
    // ["src/a.js","src/b.js"] = 2 + (len + 3) * count - 1
    let sources_len: usize = self.sources().iter().map(|s| s.len()).sum();
    size += 2 + sources_len + self.sources().len() * 3;

    // sourcesContent array
    if !self.sources_content().is_empty() {
      let content_len: usize = self
        .sources_content()
        .iter()
        .flatten()
        .map(|c| c.len())
        .sum();
      // Source content often contains special characters that need escaping
      // Estimate 10% escaping overhead for source content
      size += 19 + content_len + (content_len / 10) + self.sources_content().len() * 5;
    }

    // names array
    let names_len: usize = self.names().iter().map(|n| n.len()).sum();
    size += 2 + names_len + self.names().len() * 3;

    // mappings string (usually the largest part)
    // VLQ mappings rarely need escaping, add small overhead
    size += self.mappings.len() + 14; // "mappings":"...",

    // sourceRoot field
    if let Some(source_root) = &self.source_root {
      size += 15 + source_root.len(); // "sourceRoot":"...",
    }

    // debugId field
    if let Some(debug_id) = &self.debug_id {
      size += 12 + debug_id.len(); // "debugId":"...",
    }

    // ignoreList field: [0,1,2] - numbers as strings
    if let Some(ignore_list) = self.ignore_list() {
      // "ignoreList":[]
      size += 14;
      // Each number: up to 10 digits + comma
      size += ignore_list.len() * 6;
    }

    // Add 10% safety margin to handle edge cases (escaping, larger numbers, etc.)
    size + size / 10
  }

  /// Serialize the source map as JSON into a writer.
  pub fn write_json(&self, writer: impl Write) -> io::Result<()> {
    simd_json::to_writer(writer, self).map_err(io::Error::other)
  }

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

fn deserialize_source_map_tape(
  fields: [Option<simd_json::tape::Value<'_, '_>>; 8],
  storage: &Bytes,
) -> Result<SourceMap> {
  let [
    mappings,
    file,
    sources,
    sources_content,
    names,
    source_root,
    debug_id,
    ignore_list,
  ] = fields;
  let mappings = mappings
    .and_then(|value| value.into_string())
    .map(|text| shared_string(storage, text))
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
  Ok(SourceMap {
    version: 3,
    file: optional_tape_string(file, storage)?,
    sources: shared_slice(optional_tape_strings(sources, storage)?.into_iter()),
    sources_content: shared_slice(
      optional_tape_source_contents(sources_content, storage)?.into_iter(),
    ),
    names: shared_slice(optional_tape_strings(names, storage)?.into_iter()),
    mappings,
    source_root: optional_tape_string(source_root, storage)?,
    debug_id: optional_tape_string(debug_id, storage)?,
    ignore_list: optional_tape_u32s(ignore_list)?
      .map(|items| ThinArc::from_header_and_iter((), items.into_iter())),
  })
}

fn optional_tape_string(
  value: Option<simd_json::tape::Value<'_, '_>>,
  storage: &Bytes,
) -> Result<Option<BytesStr>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(None);
  };
  value
    .into_string()
    .map(|text| Some(shared_string(storage, text)))
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString).into())
}

fn optional_tape_strings(
  value: Option<simd_json::tape::Value<'_, '_>>,
  storage: &Bytes,
) -> Result<Vec<BytesStr>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(Vec::new());
  };
  let array = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut strings = Vec::with_capacity(array.len());
  for value in array.iter() {
    strings.push(if value.is_null() {
      BytesStr::new()
    } else {
      let text = value
        .into_string()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
      shared_string(storage, text)
    });
  }
  Ok(strings)
}

fn optional_tape_source_contents(
  value: Option<simd_json::tape::Value<'_, '_>>,
  storage: &Bytes,
) -> Result<Vec<Option<BytesStr>>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(Vec::new());
  };
  let array = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut contents = Vec::with_capacity(array.len());
  for value in array.iter() {
    contents.push(optional_tape_string(Some(value), storage)?);
  }
  Ok(contents)
}

fn optional_tape_u32s(value: Option<simd_json::tape::Value<'_, '_>>) -> Result<Option<Vec<u32>>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(None);
  };
  let array = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut items = Vec::with_capacity(array.len());
  for value in array.iter() {
    items.push(
      value
        .as_u32()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedUnsigned))?,
    );
  }
  Ok(Some(items))
}

fn deserialize_source_map(value: &BorrowedValue<'_>, storage: &Bytes) -> Result<SourceMap> {
  let object = value
    .as_object()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedMap))?;
  let mappings = required_string_field(object, "mappings")?;
  let text = |text| shared_string(storage, text);
  Ok(SourceMap {
    version: 3,
    file: optional_string_field(object, "file")?.map(text),
    sources: shared_slice(optional_string_array_field(object, "sources", storage)?.into_iter()),
    sources_content: shared_slice(
      optional_source_contents_field(object, "sourcesContent", storage)?.into_iter(),
    ),
    names: shared_slice(optional_string_array_field(object, "names", storage)?.into_iter()),
    mappings: text(mappings),
    source_root: optional_string_field(object, "sourceRoot")?.map(text),
    debug_id: optional_string_field(object, "debugId")?.map(text),
    ignore_list: optional_u32_array_field(object, "ignoreList")?
      .map(|items| ThinArc::from_header_and_iter((), items.into_iter())),
  })
}

fn shared_string(storage: &Bytes, text: &str) -> BytesStr {
  // Empty/null array entries may refer to a static empty string.
  if text.is_empty() {
    return BytesStr::new();
  }
  #[allow(unsafe_code)]
  // SAFETY: slice_ref checks that this UTF-8 string is within storage. The slice
  // contains exactly its validated bytes and independently owns their backing.
  unsafe {
    BytesStr::from_utf8_unchecked(storage.slice_ref(text.as_bytes()))
  }
}

fn required_string_field<'a>(
  object: &'a simd_json::borrowed::Object<'a>,
  key: &str,
) -> Result<&'a str> {
  object
    .get(key)
    .and_then(BorrowedValue::as_str)
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString).into())
}

fn optional_string_field<'a>(
  object: &'a simd_json::borrowed::Object<'a>,
  key: &str,
) -> Result<Option<&'a str>> {
  let Some(value) = object.get(key) else {
    return Ok(None);
  };
  if value.is_null() {
    return Ok(None);
  }
  value
    .as_str()
    .map(Some)
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString).into())
}

fn optional_string_array_field(
  object: &simd_json::borrowed::Object<'_>,
  key: &str,
  storage: &Bytes,
) -> Result<Vec<BytesStr>> {
  let Some(value) = object.get(key) else {
    return Ok(Vec::new());
  };
  if value.is_null() {
    return Ok(Vec::new());
  }
  let values = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut strings = Vec::with_capacity(values.len());
  for value in values.as_slice() {
    strings.push(if value.is_null() {
      BytesStr::new()
    } else {
      let text = value
        .as_str()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
      shared_string(storage, text)
    });
  }
  Ok(strings)
}

fn optional_source_contents_field(
  object: &simd_json::borrowed::Object<'_>,
  key: &str,
  storage: &Bytes,
) -> Result<Vec<Option<BytesStr>>> {
  let Some(value) = object.get(key).filter(|value| !value.is_null()) else {
    return Ok(Vec::new());
  };
  let values = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut contents = Vec::with_capacity(values.len());
  for value in values.as_slice() {
    contents.push(if value.is_null() {
      None
    } else {
      let text = value
        .as_str()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
      Some(shared_string(storage, text))
    });
  }
  Ok(contents)
}

fn optional_u32_array_field(
  object: &simd_json::borrowed::Object<'_>,
  key: &str,
) -> Result<Option<Vec<u32>>> {
  let Some(value) = object.get(key) else {
    return Ok(None);
  };
  if value.is_null() {
    return Ok(None);
  }
  let values = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut items = Vec::with_capacity(values.len());
  for value in values.as_slice() {
    items.push(
      value
        .as_u32()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedUnsigned))?,
    );
  }
  Ok(Some(items))
}

#[cfg(test)]
mod tests {
  use super::SourceMap;

  #[test]
  fn should_not_have_sources_content_field_when_it_is_missing() {
    let map = SourceMap::new(
      ";;".into(),
      vec!["a.js".into()],
      vec![None, None, None],
      vec!["".into(), "".into()],
    )
    .to_json();
    assert!(!map.contains("sourcesContent"));
  }

  #[test]
  fn should_reject_source_map_with_garbage_header() {
    let source_map = r#"{"version":3,"sources":["a.js"],"names":[],"mappings":"AAAA"}"#;

    assert!(SourceMap::from_json(format!(")]}}'\n{source_map}")).is_err());
    assert!(SourceMap::from_bytes(format!(")]}}'\r\n{source_map}").into_bytes()).is_err());
  }
}
