use std::sync::atomic::{AtomicU8, Ordering};

use rspack_cacheable::cacheable;

const SOURCE_MAP: u8 = 1 << 0;
const SIMPLE_SOURCE_MAP: u8 = 1 << 1;
const CHEAP: u8 = 1 << 2;
const NO_SOURCES: u8 = 1 << 3;
const INLINE: u8 = 1 << 4;

#[cacheable]
#[cfg_attr(allocative, derive(crate::rspack_allocative::Allocative))]
#[derive(Debug, Default)]
pub struct SourceMapKind(
  #[cacheable(with=rspack_cacheable::rkyv::with::AtomicLoad<rspack_cacheable::rkyv::with::Relaxed>)]
   AtomicU8,
);

impl SourceMapKind {
  pub const fn empty() -> Self {
    Self(AtomicU8::new(0))
  }

  pub fn bits(&self) -> u8 {
    self.0.load(Ordering::Relaxed)
  }

  pub fn set(&self, kind: &Self) {
    self.0.store(kind.bits(), Ordering::Relaxed);
  }

  pub fn from_enabled(enabled: bool) -> Self {
    if enabled {
      Self(AtomicU8::new(SOURCE_MAP))
    } else {
      Self::empty()
    }
  }

  pub fn from_module(module: bool) -> Self {
    if module {
      Self(AtomicU8::new(SOURCE_MAP))
    } else {
      Self(AtomicU8::new(SIMPLE_SOURCE_MAP))
    }
  }

  pub fn with_cheap(mut self, cheap: bool) -> Self {
    if cheap {
      *self.0.get_mut() |= CHEAP;
    }
    self
  }

  pub fn with_no_sources(mut self, no_sources: bool) -> Self {
    if no_sources {
      *self.0.get_mut() |= NO_SOURCES;
    }
    self
  }

  pub fn with_sources_content(self, sources_content: bool) -> Self {
    self.with_no_sources(!sources_content)
  }

  pub fn with_inline(mut self, inline: bool) -> Self {
    if inline {
      *self.0.get_mut() |= INLINE;
    }
    self
  }

  pub fn enabled(&self) -> bool {
    (self.bits() & (SOURCE_MAP | SIMPLE_SOURCE_MAP)) != 0
  }

  pub fn source_map(&self) -> bool {
    (self.bits() & SOURCE_MAP) != 0
  }

  pub fn simple_source_map(&self) -> bool {
    (self.bits() & SIMPLE_SOURCE_MAP) != 0
  }

  pub fn cheap(&self) -> bool {
    (self.bits() & CHEAP) != 0
  }

  pub fn no_sources(&self) -> bool {
    (self.bits() & NO_SOURCES) != 0
  }

  pub fn inline(&self) -> bool {
    (self.bits() & INLINE) != 0
  }

  pub fn emit_columns(&self) -> bool {
    !self.cheap()
  }
}

impl Clone for SourceMapKind {
  fn clone(&self) -> Self {
    Self(AtomicU8::new(self.bits()))
  }
}

impl PartialEq for SourceMapKind {
  fn eq(&self, other: &Self) -> bool {
    self.bits() == other.bits()
  }
}

impl Eq for SourceMapKind {}

pub trait ModuleSourceMapConfig {
  fn get_source_map_kind(&self) -> SourceMapKind;
  fn set_source_map_kind(&self, source_map: SourceMapKind);
}
