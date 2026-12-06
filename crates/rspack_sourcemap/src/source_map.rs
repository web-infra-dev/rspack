use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
};

use bytes::Bytes;
use bytes_str::BytesStr;
use serde::{Serialize, Serializer};
use triomphe::ThinArc;

use crate::{Mapping, decoder::MappingsDecoder};

pub(crate) fn is_all_none(val: &Option<ThinArc<(), Option<BytesStr>>>) -> bool {
  val
    .as_ref()
    .is_none_or(|items| items.slice.iter().all(Option::is_none))
}

pub(crate) fn shared_slice<T>(items: impl ExactSizeIterator<Item = T>) -> Option<ThinArc<(), T>> {
  // Empty field arrays need neither an allocation nor a shared reference count.
  (items.len() != 0).then(|| ThinArc::from_header_and_iter((), items))
}

fn shrink_string(text: &mut BytesStr) {
  // Unlike BytesStr::into_vec(), this conversion can reuse uniquely owned Bytes.
  let bytes: Vec<u8> = std::mem::take(text).into_bytes().into();
  let bytes = Bytes::from(bytes.into_boxed_slice());
  // SAFETY: Converting and shrinking the buffer preserves the valid UTF-8 bytes
  // from the original BytesStr.
  *text = unsafe { BytesStr::from_utf8_unchecked(bytes) };
}

fn shrink_shared_slice<T>(
  items: &mut Option<ThinArc<(), T>>,
  mut shrink: impl FnMut(&mut T),
  copy: impl FnMut(&T) -> T,
) {
  let Some(items) = items else { return };
  let unique = items.with_arc_mut(|arc| {
    let Some(items) = triomphe::Arc::get_mut(arc) else {
      return false;
    };
    for item in items.slice_mut() {
      shrink(item);
    }
    true
  });
  if !unique {
    // The old array retains these handles, so they cannot be uniquely owned.
    // Copy the visible text directly without cloning and dropping each handle.
    *items = ThinArc::from_header_and_iter((), items.slice.iter().map(copy));
  }
}

fn serialize_shared_slice<T: Serialize, S: Serializer>(
  value: &Option<ThinArc<(), T>>,
  serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
  value
    .as_ref()
    .map_or(&[][..], |items| &items.slice)
    .serialize(serializer)
}

fn serialize_ignore_list<S: Serializer>(
  value: &Option<ThinArc<(), u32>>,
  serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
  value.as_ref().map(|list| &list.slice).serialize(serializer)
}

/// A source map owning shared UTF-8 text independently of its generating Source.
/// Cloning shares immutable text and field arrays; setters replace individual fields.
#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct SourceMap {
  pub(crate) version: u8,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) file: Option<BytesStr>,
  #[serde(serialize_with = "serialize_shared_slice")]
  pub(crate) sources: Option<ThinArc<(), BytesStr>>,
  #[serde(
    rename = "sourcesContent",
    skip_serializing_if = "is_all_none",
    serialize_with = "serialize_shared_slice"
  )]
  pub(crate) sources_content: Option<ThinArc<(), Option<BytesStr>>>,
  #[serde(serialize_with = "serialize_shared_slice")]
  pub(crate) names: Option<ThinArc<(), BytesStr>>,
  pub(crate) mappings: BytesStr,
  #[serde(rename = "sourceRoot", skip_serializing_if = "Option::is_none")]
  pub(crate) source_root: Option<BytesStr>,
  #[serde(rename = "debugId", skip_serializing_if = "Option::is_none")]
  pub(crate) debug_id: Option<BytesStr>,
  #[serde(
    rename = "ignoreList",
    skip_serializing_if = "Option::is_none",
    serialize_with = "serialize_ignore_list"
  )]
  pub(crate) ignore_list: Option<ThinArc<(), u32>>,
}

impl SourceMap {
  /// Share this source map's immutable text and field arrays.
  #[inline]
  pub fn as_borrowed(&self) -> Self {
    self.clone()
  }

  /// Create a source map from shared UTF-8 text.
  #[inline]
  pub fn new(
    mappings: BytesStr,
    sources: Vec<BytesStr>,
    sources_content: Vec<Option<BytesStr>>,
    names: Vec<BytesStr>,
  ) -> Self {
    Self {
      version: 3,
      file: None,
      mappings,
      sources: shared_slice(sources.into_iter()),
      sources_content: shared_slice(sources_content.into_iter()),
      names: shared_slice(names.into_iter()),
      source_root: None,
      debug_id: None,
      ignore_list: None,
    }
  }

  /// Get the file field.
  pub fn file(&self) -> Option<&str> {
    self.file.as_deref()
  }
  /// Set the file field.
  pub fn set_file(&mut self, file: Option<BytesStr>) {
    self.file = file;
  }
  /// Get the ignoreList field.
  pub fn ignore_list(&self) -> Option<&[u32]> {
    self.ignore_list.as_ref().map(|list| &list.slice)
  }
  /// Set the ignoreList field.
  pub fn set_ignore_list(&mut self, ignore_list: Option<Cow<'_, [u32]>>) {
    self.ignore_list =
      ignore_list.map(|list| ThinArc::from_header_and_iter((), list.iter().copied()));
  }
  /// Get the decoded mappings.
  #[inline]
  pub fn decoded_mappings(&self) -> impl Iterator<Item = Mapping> + '_ {
    MappingsDecoder::new(self.mappings())
  }
  /// Get the encoded mappings.
  #[inline]
  pub fn mappings(&self) -> &str {
    &self.mappings
  }
  /// Get the shared source names.
  #[inline]
  pub fn sources(&self) -> &[BytesStr] {
    self.sources.as_ref().map_or(&[], |items| &items.slice)
  }
  /// Set the shared source names.
  pub fn set_sources<T: Into<BytesStr>>(&mut self, sources: impl IntoIterator<Item = T>) {
    self.sources = shared_slice(
      sources
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>()
        .into_iter(),
    );
  }
  /// Get a source name by index.
  #[inline]
  pub fn get_source(&self, index: usize) -> Option<&str> {
    self.sources().get(index).map(BytesStr::as_str)
  }
  /// Get the shared source contents. Missing content is None; empty text is Some("").
  #[inline]
  pub fn sources_content(&self) -> &[Option<BytesStr>] {
    self
      .sources_content
      .as_ref()
      .map_or(&[], |items| &items.slice)
  }
  /// Set the shared source contents.
  pub fn set_sources_content(&mut self, sources_content: Vec<Option<BytesStr>>) {
    self.sources_content = shared_slice(sources_content.into_iter());
  }

  /// Compact text storage to the visible contents without changing map data.
  ///
  /// This releases this map's references to larger input allocations. Ordinary
  /// uniquely owned buffers and field arrays can be reused; shared, static, and
  /// `Bytes::from_owner` text may be copied even if it is already compact.
  /// Other maps that share the old storage remain unchanged and may retain it.
  /// Prefer this for long-lived maps after removing or replacing fields; maps
  /// that are immediately serialized and dropped do not need compaction.
  pub fn shrink_to_fit(&mut self) {
    for text in self
      .file
      .iter_mut()
      .chain(self.source_root.iter_mut())
      .chain(self.debug_id.iter_mut())
    {
      shrink_string(text);
    }
    shrink_string(&mut self.mappings);
    let copy = |text: &BytesStr| BytesStr::from_str_slice(text);
    shrink_shared_slice(&mut self.sources, shrink_string, copy);
    shrink_shared_slice(&mut self.names, shrink_string, copy);
    if !is_all_none(&self.sources_content) {
      shrink_shared_slice(
        &mut self.sources_content,
        |content| {
          if let Some(text) = content {
            shrink_string(text);
          }
        },
        |content| content.as_deref().map(BytesStr::from_str_slice),
      );
    }
  }
  /// Get shared source content by index.
  #[inline]
  pub fn get_source_content(&self, index: usize) -> Option<&BytesStr> {
    self.sources_content().get(index).and_then(Option::as_ref)
  }
  /// Get the shared names.
  #[inline]
  pub fn names(&self) -> &[BytesStr] {
    self.names.as_ref().map_or(&[], |items| &items.slice)
  }
  /// Get a name by index.
  #[inline]
  pub fn get_name(&self, index: usize) -> Option<&str> {
    self.names().get(index).map(BytesStr::as_str)
  }
  /// Set the shared names.
  pub fn set_names<T: Into<BytesStr>>(&mut self, names: impl IntoIterator<Item = T>) {
    self.names = shared_slice(
      names
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>()
        .into_iter(),
    );
  }
  /// Get the source root.
  #[inline]
  pub fn source_root(&self) -> Option<&str> {
    self.source_root.as_deref()
  }
  /// Set the source root.
  pub fn set_source_root(&mut self, source_root: Option<BytesStr>) {
    self.source_root = source_root;
  }
  /// Set the debug identifier.
  pub fn set_debug_id(&mut self, debug_id: Option<BytesStr>) {
    self.debug_id = debug_id;
  }
  /// Get the debug identifier.
  pub fn get_debug_id(&self) -> Option<&str> {
    self.debug_id.as_deref()
  }
}

impl std::fmt::Debug for SourceMap {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::result::Result<(), std::fmt::Error> {
    let indent = f.width().unwrap_or(0);
    let indent_str = format!("{:indent$}", "", indent = indent);

    write!(
      f,
      "{indent_str}SourceMap::from_json({:?}.to_string()).unwrap()",
      self.to_json()
    )?;

    Ok(())
  }
}

impl Hash for SourceMap {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.file.hash(state);
    self.mappings.hash(state);
    self.sources().hash(state);
    self.sources_content().hash(state);
    self.names().hash(state);
    self.source_root.hash(state);
    self.ignore_list().hash(state);
  }
}

/// Decode the mappings of a source map in generated order.
#[inline]
pub fn decode_mappings(source_map: &SourceMap) -> impl Iterator<Item = Mapping> + '_ {
  source_map.decoded_mappings()
}
