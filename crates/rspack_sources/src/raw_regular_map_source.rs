use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
  sync::OnceLock,
};

use crate::{
  MapOptions, Source, SourceMap, SourceValue,
  helpers::{Chunks, RawRopeChunks, StreamChunks},
  source_map_json::{
    CountingWriter, JsonPart, quoted_json, sources_content_rope, visit_map_json_parts,
  },
};

/// An external regular map asset. Its fields are retained and serialized on demand.
#[cfg_attr(feature = "allocative", derive(rspack_allocative::Allocative))]
pub struct RawRegularMapSource {
  map: SourceMap,
  version: Cow<'static, str>,
  ignore_list: Option<String>,
  size: OnceLock<usize>,
}

impl RawRegularMapSource {
  /// Create a JSON source map asset.
  pub fn new(map: SourceMap) -> Self {
    let version = if map.version == 3 {
      Cow::Borrowed("3")
    } else {
      Cow::Owned(map.version.to_string())
    };
    let ignore_list = map
      .ignore_list()
      .map(|list| simd_json::to_string(list).expect("serialize ignoreList"));
    Self {
      map,
      version,
      ignore_list,
      size: OnceLock::new(),
    }
  }

  pub(crate) fn source_map(&self) -> &SourceMap {
    &self.map
  }

  fn to_json(&self) -> String {
    // Reuse the capacity estimate and concrete Vec writer so emission needs
    // only one SIMD serialization pass. Retain the length, never the JSON.
    let json = self.map.to_json();
    let _ = self.size.set(json.len());
    json
  }

  fn serialized_size(&self) -> usize {
    *self.size.get_or_init(|| {
      self
        .write_counted(io::sink())
        .expect("count map JSON bytes")
    })
  }

  fn write_counted(&self, inner: impl Write) -> io::Result<usize> {
    let mut writer = CountingWriter { inner, written: 0 };
    self.map.write_json(&mut writer as &mut dyn Write)?;
    Ok(writer.written)
  }
}

impl Source for RawRegularMapSource {
  fn mapped(&self) -> bool {
    false
  }

  fn source(&self) -> SourceValue<'_> {
    SourceValue::String(Cow::Owned(self.to_json()))
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    visit_map_json_parts(
      &self.map,
      &self.version,
      self.ignore_list.as_deref(),
      &mut |part| {
        match part {
          JsonPart::Raw(s) => on_chunk(s),
          JsonPart::String(value) => quoted_json(value, on_chunk),
          JsonPart::SourcesContent(content) => sources_content_rope(content, on_chunk),
        }
        Ok(())
      },
    )
    .expect("visiting map JSON parts cannot fail");
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    Cow::Owned(self.to_json().into_bytes())
  }

  fn size(&self) -> usize {
    self.serialized_size()
  }

  fn map(&self, _: &MapOptions) -> Option<SourceMap> {
    None
  }

  fn to_writer(&self, writer: &mut dyn Write) -> io::Result<()> {
    if self.size.get().is_some() {
      return self.map.write_json(writer);
    }
    let written = self.write_counted(writer)?;
    let _ = self.size.set(written);
    Ok(())
  }
}

impl PartialEq for RawRegularMapSource {
  fn eq(&self, other: &Self) -> bool {
    std::ptr::eq(self, other) || self.map == other.map
  }
}
impl Eq for RawRegularMapSource {}

impl Hash for RawRegularMapSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    "RawRegularMapSource".hash(state);
    self.map.hash(state);
  }
}

impl std::fmt::Debug for RawRegularMapSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RawRegularMapSource")
      .field("size", &self.size())
      .field("sources", &self.source_map().sources().len())
      .finish()
  }
}

impl StreamChunks for RawRegularMapSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(RawRopeChunks(self))
  }
}
