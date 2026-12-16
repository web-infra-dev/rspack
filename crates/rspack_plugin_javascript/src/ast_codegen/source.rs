use std::{
  borrow::Cow,
  fmt,
  hash::{Hash, Hasher},
  sync::OnceLock,
};

use rspack_core::rspack_sources::{
  MapOptions, RawStringSource, Source, SourceMap, SourceValue,
  stream_chunks::{Chunks, StreamChunks},
};
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::AstCtx;

use super::Retained;

pub struct ChunkSource {
  linked: Option<Retained>,
  printed: OnceLock<RawStringSource>,
}
impl ChunkSource {
  // NormalModule wraps generated sources. Only unwrap the transparent cache,
  // never a text replacement or a source returned by a user plugin.
  pub fn get(source: &rspack_core::rspack_sources::BoxSource) -> Option<&Self> {
    let inner = source
      .as_ref()
      .as_any()
      .downcast_ref::<rspack_core::rspack_sources::CachedSource>()
      .map_or(source, |s| s.inner());
    inner.as_ref().as_any().downcast_ref()
  }
  pub(super) fn new(linked: Retained) -> Self {
    Self {
      linked: Some(linked),
      printed: OnceLock::new(),
    }
  }
  pub(super) fn finish(tree: &AstCtx<'_>) -> Self {
    Self {
      linked: None,
      printed: OnceLock::from(Self::print(tree)),
    }
  }
  pub fn estimate(&self) -> usize {
    self
      .linked
      .as_ref()
      .map_or_else(|| self.text().size(), |s| s.bytes)
  }
  pub fn thaw<'a>(&'a self, allocator: &'a Allocator) -> Option<AstCtx<'a>> {
    Some(self.linked.as_ref()?.program.thaw_in(allocator))
  }
  fn print(tree: &AstCtx<'_>) -> RawStringSource {
    tracing::info_span!(target: "rspack_ast", "ast.print").in_scope(|| {
      RawStringSource::from(swc_next_ecma_codegen::generate(tree, Default::default()).code)
    })
  }
  fn text(&self) -> &RawStringSource {
    self.printed.get_or_init(|| {
      let arena = Allocator::new();
      Self::print(
        &self
          .thaw(&arena)
          .expect("unprinted chunks retain their program"),
      )
    })
  }
}
impl fmt::Debug for ChunkSource {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ChunkSource")
      .field("bytes", &self.estimate())
      .finish()
  }
}
impl PartialEq for ChunkSource {
  fn eq(&self, other: &Self) -> bool {
    match (&self.linked, &other.linked) {
      (Some(a), Some(b)) => a.program == b.program,
      (None, None) => self.text() == other.text(),
      _ => false,
    }
  }
}
impl Eq for ChunkSource {}
impl Hash for ChunkSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    // Linked programs contain no external source slices, comments or mappings.
    "rspack-ast:0.11.0:iife:v1".hash(state);
    if let Some(linked) = &self.linked {
      linked.program.wire_bytes().hash(state);
    } else {
      self.text().hash(state);
    }
  }
}
impl Source for ChunkSource {
  fn source(&self) -> SourceValue<'_> {
    self.text().source()
  }
  fn rope<'a>(&'a self, cb: &mut dyn FnMut(&'a str)) {
    self.text().rope(cb)
  }
  fn buffer(&self) -> Cow<'_, [u8]> {
    self.text().buffer()
  }
  fn size(&self) -> usize {
    self.text().size()
  }
  fn mapped(&self) -> bool {
    false
  }
  fn map(&self, _: &MapOptions) -> Option<SourceMap> {
    None
  }
  fn to_writer(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
    self.text().to_writer(w)
  }
}
impl StreamChunks for ChunkSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    self.text().stream_chunks()
  }
}
