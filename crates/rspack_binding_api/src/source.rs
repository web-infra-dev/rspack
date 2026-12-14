use std::{borrow::Cow, cell::Cell, hash::Hash, sync::Arc};

use napi::JsString;
use napi_derive::napi;
use rspack_core::rspack_sources::{
  BoxSource, CachedSource, ConcatSource, MapOptions, OriginalSource, RawBufferSource,
  RawStringSource, ReplaceSource, Source, SourceExt, SourceMap, SourceMapSource, SourceValue,
  WithoutOriginalOptions, is_buffer_source, utf16_len,
};
use rspack_napi::napi::bindgen_prelude::*;

use crate::error::RspackResultToNapiResultExt;

/// Source data transferred from JavaScript.
///
/// Raw content is borrowed for the duration of the binding call. Structured sources
/// recursively reference native source handles, concatenations, or replacements.
/// Fallback callbacks run synchronously during conversion and are never retained
/// by the native source graph.
pub enum JsSourceFromJs<'jsobject> {
  Raw {
    content: Either<String, BufferSlice<'jsobject>>,
    map: Option<String>,
  },
  Native {
    handle: ClassInstance<'jsobject, JsNativeSource>,
  },
  Concat {
    children: Vec<JsSourceFromJs<'jsobject>>,
  },
  Replace {
    original: Box<JsSourceFromJs<'jsobject>>,
    replacements: Vec<JsReplaceSourceEdit>,
    fallback: Function<'jsobject, (), JsSourceFromJs<'jsobject>>,
  },
}

impl TypeName for JsSourceFromJs<'_> {
  fn type_name() -> &'static str {
    "JsSourceFromJs"
  }

  fn value_type() -> napi::ValueType {
    napi::ValueType::Object
  }
}

impl ValidateNapiValue for JsSourceFromJs<'_> {}

impl FromNapiValue for JsSourceFromJs<'_> {
  unsafe fn from_napi_value(env: sys::napi_env, value: sys::napi_value) -> Result<Self> {
    let object = unsafe { Object::from_napi_value(env, value)? };
    let kind: String = object.get_named_property("kind")?;
    match kind.as_str() {
      "raw" => Ok(Self::Raw {
        content: object.get_named_property("content")?,
        map: object.get_named_property("map")?,
      }),
      "native" => Ok(Self::Native {
        handle: object.get_named_property("handle")?,
      }),
      "concat" => Ok(Self::Concat {
        children: object.get_named_property("children")?,
      }),
      "replace" => Ok(Self::Replace {
        original: Box::new(object.get_named_property("original")?),
        replacements: object.get_named_property("replacements")?,
        fallback: object.get_named_property("fallback")?,
      }),
      _ => Err(napi::Error::from_reason(format!(
        "Unknown source kind: {kind}"
      ))),
    }
  }
}

impl<'jsobject> TryFrom<JsSourceFromJs<'jsobject>> for BoxSource {
  type Error = napi::Error;

  fn try_from(value: JsSourceFromJs<'jsobject>) -> Result<Self> {
    let source: BoxSource = match value {
      JsSourceFromJs::Native { handle } => Arc::clone(&handle.inner),
      JsSourceFromJs::Concat { children } => {
        let mut sources = Vec::with_capacity(children.len());
        for child in children {
          let mut source: BoxSource = child.try_into()?;
          // JS ConcatSource.source() coerces Buffer children to text.
          if is_buffer_source(source.as_ref()) {
            source =
              RawStringSource::from(source.source().into_string_lossy().into_owned()).boxed();
          }
          sources.push(source);
        }
        ConcatSource::new(sources).boxed()
      }
      JsSourceFromJs::Replace {
        original,
        replacements,
        fallback,
      } => {
        let source = (*original).try_into()?;
        match apply_replacements(source, replacements) {
          Some(source) => source,
          None => return fallback.call(())?.try_into(),
        }
      }
      JsSourceFromJs::Raw { content, map } => match content {
        Either::A(string) => {
          if let Some(json) = map {
            let source_map =
              SourceMap::from_json(json).map_err(|e| napi::Error::from_reason(format!("{e}")))?;
            SourceMapSource::new(WithoutOriginalOptions {
              value: string,
              name: "inmemory://from js",
              source_map,
            })
            .boxed()
          } else {
            RawStringSource::from(string).boxed()
          }
        }
        Either::B(buffer) => RawBufferSource::from(buffer.to_vec()).boxed(),
      },
    };
    Ok(source)
  }
}

#[napi(object)]
pub struct JsSourceToJs {
  pub source: Either<String, Buffer>,
  pub map: Option<String>,
}

impl From<String> for JsSourceToJs {
  fn from(source: String) -> Self {
    Self {
      source: Either::A(source),
      map: None,
    }
  }
}

impl TryFrom<&BoxSource> for JsSourceToJs {
  type Error = napi::Error;

  fn try_from(value: &BoxSource) -> Result<Self> {
    match value.source() {
      SourceValue::String(string) => {
        let map = value.map(&MapOptions::default());
        let json = map.map(|m| m.to_json());
        Ok(JsSourceToJs {
          source: Either::A(string.into_owned()),
          map: json,
        })
      }
      SourceValue::Buffer(bytes) => Ok(JsSourceToJs {
        source: Either::B(Buffer::from(bytes.to_vec())),
        map: None,
      }),
    }
  }
}

impl From<JsSourceToJs> for BoxSource {
  fn from(value: JsSourceToJs) -> Self {
    match value.source {
      Either::A(string) => match value.map {
        Some(map) => SourceMapSource::new(WithoutOriginalOptions {
          value: string,
          name: "inmemory://from js",
          #[allow(clippy::unwrap_used)]
          source_map: SourceMap::from_json(map).unwrap(),
        })
        .boxed(),
        None => RawStringSource::from(string).boxed(),
      },
      Either::B(buffer) => RawBufferSource::from(buffer.to_vec()).boxed(),
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsSourceWithLazyMap<'a> {
  pub source: Option<Either<&'a str, BufferSlice<'a>>>,
  #[napi(ts_type = "string | (() => string)")]
  pub map: Option<Function<'a, (), String>>,
  // Text assets can defer both JS representations until the first read.
  pub native_source: Option<JsNativeSource>,
  pub text_size: Option<f64>,
}

impl<'a> JsSourceWithLazyMap<'a> {
  pub fn from_asset(env: &'a Env, source: &BoxSource) -> Result<Self> {
    let value = source.source();
    let text_size = (!value.is_buffer()).then(|| value.as_bytes().len() as f64);
    // Borrowed text can be read directly from the snapshot on demand. Keep
    // already flattened content so composite sources only have to render once.
    let content = match value {
      SourceValue::String(Cow::Borrowed(_)) => None,
      _ => Some(Either::B(BufferSlice::copy_from(env, value.as_bytes())?)),
    };
    Ok(Self {
      source: content,
      map: if text_size.is_some() {
        LazySourceMap::to_js(env, source)?
      } else {
        None
      },
      native_source: Some(JsNativeSource {
        inner: Arc::clone(source),
      }),
      text_size,
    })
  }

  pub fn to_js<'env>(env: &'env Env, source: &BoxSource) -> Result<Unknown<'env>> {
    // Keep owned SourceValue content alive until N-API has copied the borrowed string.
    let value = source.source();
    let (source, map) = match &value {
      SourceValue::String(text) => (Either::A(text.as_ref()), LazySourceMap::to_js(env, source)?),
      SourceValue::Buffer(bytes) => (Either::B(BufferSlice::copy_from(env, bytes)?), None),
    };
    JsSourceWithLazyMap {
      source: Some(source),
      map,
      native_source: None,
      text_size: None,
    }
    .into_unknown(env)
  }
}

// Preserve map()'s Some/None result without generating a map for the common module sources.
// Composite or custom sources can discard all mappings, so their presence is left unknown.
fn has_map_without_generation(source: &dyn Source) -> Option<bool> {
  let any = source.as_any();
  if let Some(source) = any.downcast_ref::<OriginalSource>() {
    // With columns enabled, OriginalSource maps every token except standalone newlines.
    return Some(source.value().bytes().any(|byte| byte != b'\n'));
  }
  if let Some(source) = any.downcast_ref::<SourceMapSource>() {
    // A directly supplied map is present even when its mappings are empty.
    return source.inner_source_map().is_none().then_some(true);
  }
  if let Some(source) = any.downcast_ref::<CachedSource>() {
    return has_map_without_generation(source.inner().as_ref());
  }
  (!source.mapped()).then_some(false)
}

/// An owned source snapshot that defers map generation until JavaScript reads its serialized map.
/// Sources whose map presence cannot be determined cheaply initialize the map eagerly.
enum LazySourceMap {
  Source(BoxSource),
  Map(Box<SourceMap>),
}

impl LazySourceMap {
  fn from_source(source: &BoxSource) -> Option<Self> {
    match has_map_without_generation(source.as_ref()) {
      Some(false) => None,
      Some(true) => Some(Self::Source(Arc::clone(source))),
      // Keep RawSource / SourceMapSource selection exact for sources without a cheap presence check.
      None => source
        .map(&MapOptions::default())
        .map(|map| Self::Map(Box::new(map))),
    }
  }

  fn to_js<'a>(env: &'a Env, source: &BoxSource) -> Result<Option<Function<'a, (), String>>> {
    Self::from_source(source)
      .map(|map| {
        // The callback owns the snapshot until its first call or JavaScript GC.
        let pending = Cell::new(Some(map));
        env.create_function_from_closure("map", move |_| {
          pending
            .take()
            .ok_or_else(|| napi::Error::from_reason("Source map has already been consumed"))?
            .to_json()
        })
      })
      .transpose()
  }

  fn to_json(&self) -> Result<String> {
    match self {
      Self::Source(source) => source
        .map(&MapOptions::default())
        .map(|map| map.to_json())
        .ok_or_else(|| napi::Error::from_reason("Source map is not available")),
      Self::Map(map) => Ok(map.to_json()),
    }
  }
}

/// An owned source reference transferred from the compiler to JavaScript.
///
/// JavaScript can reuse this snapshot even after the asset has been replaced.
#[napi]
pub struct JsNativeSource {
  pub(crate) inner: BoxSource,
}

#[napi(object)]
pub struct JsReplaceSourceEdit {
  pub start: f64,
  pub end: f64,
  pub content: String,
  pub name: Option<String>,
}

fn floor_js_source_index(index: f64) -> Option<u32> {
  if !index.is_finite() {
    return None;
  }
  let index = index.floor();
  if index < 0.0 || index > u32::MAX as f64 {
    return None;
  }
  Some(index as u32)
}

#[napi]
impl JsNativeSource {
  #[napi]
  pub fn get_buffer<'a>(&self, env: &'a Env) -> Result<BufferSlice<'a>> {
    BufferSlice::copy_from(env, self.inner.source().as_bytes())
  }

  #[napi]
  pub fn get_text<'a>(&self, env: &'a Env) -> Result<JsString<'a>> {
    env.create_string(self.inner.source().into_string_lossy())
  }

  #[napi(factory, ts_args_type = "source: JsSourceFromJs")]
  pub fn from_source(source: JsSourceFromJs) -> Result<Self> {
    Ok(Self {
      inner: source.try_into()?,
    })
  }
}

fn apply_replacements(
  inner: BoxSource,
  replacements: Vec<JsReplaceSourceEdit>,
) -> Option<BoxSource> {
  if replacements.is_empty() {
    return Some(inner);
  }

  // `rope` presents binary sources as lossy text, so preserve the JavaScript
  // fallback for them before converting positions.
  if is_buffer_source(inner.as_ref()) {
    return None;
  }

  let mut edits = Vec::with_capacity(replacements.len());
  let mut previous_end = 0;
  for replacement in replacements {
    let start = floor_js_source_index(replacement.start)?;
    let end = floor_js_source_index(replacement.end + 1.0)?;
    if start < previous_end || end < start {
      return None;
    }
    edits.push((
      start,
      end,
      replacement.content,
      replacement.name.filter(|name| !name.is_empty()),
    ));
    previous_end = end;
  }

  let mut endpoints = Vec::with_capacity(edits.len() * 2);
  for (start, end, _, _) in &edits {
    endpoints.push(*start);
    endpoints.push(*end);
  }
  let mut byte_endpoints = vec![0usize; endpoints.len()];
  let mut endpoint_index = 0;
  while endpoints.get(endpoint_index) == Some(&0) {
    endpoint_index += 1;
  }

  let mut utf16_start = 0u32;
  let mut byte_start = 0usize;
  let mut failed = false;
  if endpoint_index < endpoints.len() {
    inner.rope(&mut |chunk| {
      if failed {
        return;
      }
      if endpoint_index == endpoints.len() {
        return;
      }
      let chunk_utf16_len = match u32::try_from(utf16_len(chunk)) {
        Ok(len) => len,
        Err(_) => {
          failed = true;
          return;
        }
      };
      let Some(utf16_end) = utf16_start.checked_add(chunk_utf16_len) else {
        failed = true;
        return;
      };
      let chunk_is_ascii = chunk_utf16_len as usize == chunk.len();

      if chunk_is_ascii {
        while let Some(target) = endpoints
          .get(endpoint_index)
          .copied()
          .filter(|target| *target <= utf16_end)
        {
          let local_byte = (target - utf16_start) as usize;
          byte_endpoints[endpoint_index] = byte_start + local_byte;
          endpoint_index += 1;
        }
      } else {
        let mut chars = chunk.char_indices();
        let mut next_char = chars.next();
        let mut local_utf16 = 0u32;
        let mut local_byte = 0usize;
        while let Some(target) = endpoints
          .get(endpoint_index)
          .copied()
          .filter(|target| *target <= utf16_end)
        {
          let target_local = target - utf16_start;
          if target_local == chunk_utf16_len {
            local_byte = chunk.len();
          } else {
            while local_utf16 < target_local {
              let Some((char_byte, ch)) = next_char.take() else {
                failed = true;
                break;
              };
              let next_utf16 = local_utf16 + ch.len_utf16() as u32;
              if next_utf16 > target_local {
                // JavaScript indices can point between a surrogate pair, but Rust
                // strings cannot represent that boundary. Fall back in JavaScript.
                failed = true;
                break;
              }
              local_utf16 = next_utf16;
              local_byte = char_byte + ch.len_utf8();
              next_char = chars.next();
            }
          }
          if failed {
            break;
          }
          byte_endpoints[endpoint_index] = byte_start + local_byte;
          endpoint_index += 1;
        }
      }
      utf16_start = utf16_end;
      byte_start += chunk.len();
    });
  }
  if failed || endpoint_index != endpoints.len() {
    return None;
  }

  let mut source = ReplaceSource::new(inner);
  for ((_, _, content, name), byte_offsets) in
    edits.into_iter().zip(byte_endpoints.as_chunks::<2>().0)
  {
    let start = u32::try_from(byte_offsets[0]).ok()?;
    let end = u32::try_from(byte_offsets[1]).ok()?;
    source.replace(start, end, content, name);
  }
  Some(source.boxed())
}
