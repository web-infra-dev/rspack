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

#[inline]
pub fn starts_with_url_scheme(s: &str) -> bool {
  let Some(end) = memchr::memchr(b':', s.as_bytes()) else {
    return false;
  };
  let mut chars = s[..end].chars();
  matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
    && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

#[inline]
pub fn starts_with_windows_drive_letter(s: &str) -> bool {
  let bytes = s.as_bytes();
  bytes.len() >= 2
    && bytes[0].is_ascii_alphabetic()
    && matches!(bytes[1], b':' | b'|')
    && (bytes.len() == 2 || matches!(bytes[2], b'/' | b'\\' | b'?' | b'#'))
}

#[inline]
pub fn is_relative_source_name(s: &str) -> bool {
  // Source map `sources` entries are URL references. Per ECMA-426
  // "9 Source map format", each source is a potentially relative URL; per
  // "9.3 Resolving sources", non-absolute sources are resolved against the
  // source map URL.
  //
  // WHATWG URL "4.3 URL writing" gives the useful forms here:
  // - absolute URLs: `webpack://...`, `file://...`, `data:...`
  // - scheme-relative URLs: `//host/path`
  // - path-absolute URLs: `/path`
  // - path-relative, scheme-less URLs: `index.js`, `./index.js`, `../index.js`
  //
  // Only path-relative, scheme-less URLs depend on the source map location, so
  // only they need to be canonicalized before names are deduplicated across
  // assets.
  //
  // WHATWG URL "4.2 URL miscellaneous" defines "Windows drive letter",
  // "normalized Windows drive letter", and "starts with a Windows drive
  // letter"; keep those Windows absolute paths (`C:/...`, `C:\...`, `C|/...`)
  // and backslash-rooted Windows paths (`\\server\share`) verbatim.
  match s.as_bytes().first() {
    None | Some(b'/' | b'\\') => false,
    Some(first) if first.is_ascii_alphabetic() => {
      !starts_with_windows_drive_letter(s) && !starts_with_url_scheme(s)
    }
    Some(_) => true,
  }
}
