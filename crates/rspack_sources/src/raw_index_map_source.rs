use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
  iter::once,
  sync::OnceLock,
};

use bytes_str::BytesStr;
use triomphe::ThinArc;

use crate::{
  BoxSource, IndexSourceMap, MapOptions, RawRegularMapSource, RawStringSource, Result, Source,
  SourceExt, SourceMap, SourceValue,
  helpers::{Chunks, RawRopeChunks, StreamChunks},
  raw_regular_map_source::{CountingWriter, Part, map_json_parts, sources_content_rope},
  source::is_all_none,
};

#[cfg_attr(feature = "allocative", derive(rspack_allocative::Allocative))]
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct SectionContent {
  pub(crate) offset: usize,
  pub(crate) sources: ThinArc<(), Option<BytesStr>>,
}

/// An external index source map with encoded metadata and shared original source text.
/// The `sourcesContent` arrays are serialized on demand.
#[cfg_attr(feature = "allocative", derive(rspack_allocative::Allocative))]
pub struct RawIndexMapSource {
  json: BytesStr,
  contents: Box<[SectionContent]>,
  size: OnceLock<usize>,
}

impl RawIndexMapSource {
  /// Create the output source for an index map.
  pub fn from_index_map(
    map: IndexSourceMap,
    file: &str,
    debug_id: Option<&str>,
  ) -> Result<BoxSource> {
    if !map
      .sections()
      .iter()
      .any(|section| !is_all_none(&section.map.sources_content))
    {
      // Without original text to share, keep just the serialized bytes.
      return Ok(RawStringSource::from(map.to_json(Some(file), debug_id)?).boxed());
    }
    if map.sections().len() == 1 {
      let mut map = map.into_regular().expect("single section");
      map.set_file(Some(BytesStr::from_str_slice(file)));
      if let Some(debug_id) = debug_id {
        map.set_debug_id(Some(BytesStr::from_str_slice(debug_id)));
      }
      return Ok(RawRegularMapSource::new(map).boxed());
    }

    let mut json = Vec::with_capacity(
      64 + map
        .sections()
        .iter()
        .map(|section| 200 + section.map.mappings().len())
        .sum::<usize>(),
    );
    json.extend_from_slice(b"{\"version\":3,\"file\":");
    simd_json::to_writer(&mut json, file)?;
    if let Some(debug_id) = debug_id {
      json.extend_from_slice(b",\"debugId\":");
      simd_json::to_writer(&mut json, debug_id)?;
    }
    json.extend_from_slice(b",\"sections\":[");

    let mut contents = Vec::with_capacity(map.sections().len());
    for (index, section) in map.into_sections().into_iter().enumerate() {
      if index != 0 {
        json.push(b',');
      }
      json.extend_from_slice(b"{\"offset\":");
      simd_json::to_writer(&mut json, &section.offset)?;
      json.extend_from_slice(b",\"map\":");
      let map = section.map;
      let ignore_list = map.ignore_list().map(simd_json::to_string).transpose()?;
      for part in map_json_parts(&map, "3", ignore_list.as_deref()) {
        match part {
          Part::Raw(value) => json.extend_from_slice(value.as_bytes()),
          Part::String(value) => simd_json::to_writer(&mut json, value)?,
          Part::SourcesContent(_) => {
            json.extend_from_slice(b",\"sourcesContent\":");
            contents.push(SectionContent {
              offset: json.len(),
              sources: map
                .sources_content
                .as_ref()
                .expect("present sourcesContent")
                .clone(),
            });
          }
        }
      }
      json.push(b'}');
    }
    json.extend_from_slice(b"]}");
    // SAFETY: All writes use UTF-8 strings or the JSON serializer.
    let json =
      unsafe { BytesStr::from_utf8_unchecked(bytes::Bytes::from(json.into_boxed_slice())) };
    Ok(Self::from_parts(json, contents).boxed())
  }

  pub(crate) fn from_parts(json: BytesStr, contents: Vec<SectionContent>) -> Self {
    Self {
      json,
      contents: contents.into_boxed_slice(),
      size: OnceLock::new(),
    }
  }

  pub(crate) fn parts(&self) -> (&BytesStr, &[SectionContent]) {
    (&self.json, &self.contents)
  }

  fn fragments(&self) -> impl Iterator<Item = (&str, Option<&[Option<BytesStr>]>)> {
    let mut start = 0;
    let end = self.contents.last().map_or(0, |content| content.offset);
    self
      .contents
      .iter()
      .map(move |content| {
        let json = &self.json[start..content.offset];
        start = content.offset;
        (json, Some(&content.sources.slice[..]))
      })
      .chain(once((&self.json[end..], None)))
  }

  fn write_json(&self, mut writer: impl Write) -> io::Result<()> {
    for (json, content) in self.fragments() {
      writer.write_all(json.as_bytes())?;
      if let Some(content) = content {
        simd_json::to_writer(&mut writer, content).map_err(io::Error::other)?;
      }
    }
    Ok(())
  }

  fn write_counted(&self, inner: impl Write) -> io::Result<usize> {
    let mut writer = CountingWriter { inner, written: 0 };
    self.write_json(&mut writer as &mut dyn Write)?;
    Ok(writer.written)
  }

  fn to_bytes(&self) -> Vec<u8> {
    let capacity = self.size.get().copied().unwrap_or_else(|| {
      let text_len = self
        .contents
        .iter()
        .flat_map(|section| section.sources.slice.iter().flatten())
        .map(|text| text.len() + 3)
        .sum::<usize>();
      self.json.len() + text_len + text_len / 5
    });
    let mut buffer = Vec::with_capacity(capacity);
    self
      .write_json(&mut buffer)
      .expect("serialize index source map");
    let _ = self.size.set(buffer.len());
    buffer
  }
}

impl Source for RawIndexMapSource {
  fn mapped(&self) -> bool {
    false
  }

  fn source(&self) -> SourceValue<'_> {
    // SAFETY: The metadata and serialized source contents are valid UTF-8.
    SourceValue::String(Cow::Owned(unsafe {
      String::from_utf8_unchecked(self.to_bytes())
    }))
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    Cow::Owned(self.to_bytes())
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    for (json, content) in self.fragments() {
      on_chunk(json);
      if let Some(content) = content {
        sources_content_rope(content, on_chunk);
      }
    }
  }

  fn size(&self) -> usize {
    *self.size.get_or_init(|| {
      self
        .write_counted(io::sink())
        .expect("count index map bytes")
    })
  }

  fn map(&self, _: &MapOptions) -> Option<SourceMap> {
    None
  }

  fn to_writer(&self, writer: &mut dyn Write) -> io::Result<()> {
    if self.size.get().is_some() {
      return self.write_json(writer);
    }
    let written = self.write_counted(writer)?;
    let _ = self.size.set(written);
    Ok(())
  }
}

impl PartialEq for RawIndexMapSource {
  fn eq(&self, other: &Self) -> bool {
    std::ptr::eq(self, other) || self.parts() == other.parts()
  }
}
impl Eq for RawIndexMapSource {}

impl Hash for RawIndexMapSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    "RawIndexMapSource".hash(state);
    self.parts().hash(state);
  }
}

impl std::fmt::Debug for RawIndexMapSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RawIndexMapSource")
      .field("size", &self.size())
      .field("sources_content_arrays", &self.contents.len())
      .finish()
  }
}

impl StreamChunks for RawIndexMapSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(RawRopeChunks(self))
  }
}
