use bitflags::bitflags;
use rspack_cacheable::cacheable;

#[cacheable]
#[derive(Debug, PartialEq, Hash, Eq, Clone, Copy, PartialOrd, Ord)]
pub struct SourceMapKind(u8);

bitflags! {
    impl SourceMapKind: u8 {
      /// Enable module source maps and request mappings to the original source from loaders.
      const SourceMap = 1 << 0;
      /// Enable module source maps without requesting source maps from JavaScript loaders.
      const SimpleSourceMap = 1 << 1;
      /// Emit line-level mappings without column information.
      const Cheap = 1 << 2;
      /// Omit original source text from the map's `sourcesContent`.
      const NoSources = 1 << 3;
      /// Allow CSS embedded in JavaScript to include its source map as a data URL.
      const Inline = 1 << 4;
  }
}

impl Default for SourceMapKind {
  fn default() -> Self {
    SourceMapKind::empty()
  }
}

impl SourceMapKind {
  pub fn from_enabled(enabled: bool) -> Self {
    if enabled {
      SourceMapKind::SourceMap
    } else {
      SourceMapKind::empty()
    }
  }

  pub fn from_module(module: bool) -> Self {
    if module {
      SourceMapKind::SourceMap
    } else {
      SourceMapKind::SimpleSourceMap
    }
  }

  pub fn with_cheap(mut self, cheap: bool) -> Self {
    if cheap {
      self |= SourceMapKind::Cheap;
    }
    self
  }

  pub fn with_no_sources(mut self, no_sources: bool) -> Self {
    if no_sources {
      self |= SourceMapKind::NoSources;
    }
    self
  }

  pub fn with_sources_content(self, sources_content: bool) -> Self {
    self.with_no_sources(!sources_content)
  }

  pub fn with_inline(mut self, inline: bool) -> Self {
    if inline {
      self |= SourceMapKind::Inline;
    }
    self
  }

  pub fn merge(self, other: Self) -> Self {
    let mut merged = self | other;
    // Keep columns if either enabled plugin needs them.
    if (self.enabled() && !self.cheap()) || (other.enabled() && !other.cheap()) {
      merged.remove(Self::Cheap);
    }
    merged
  }

  pub fn enabled(&self) -> bool {
    self.source_map() || self.simple_source_map()
  }

  pub fn source_map(&self) -> bool {
    self.contains(SourceMapKind::SourceMap)
  }

  pub fn simple_source_map(&self) -> bool {
    self.contains(SourceMapKind::SimpleSourceMap)
  }

  pub fn cheap(&self) -> bool {
    self.contains(SourceMapKind::Cheap)
  }

  pub fn no_sources(&self) -> bool {
    self.contains(SourceMapKind::NoSources)
  }

  pub fn emit_columns(&self) -> bool {
    !self.cheap()
  }
}

pub trait ModuleSourceMapConfig {
  fn get_source_map_kind(&self) -> &SourceMapKind;
  fn set_source_map_kind(&mut self, source_map: SourceMapKind);
}
