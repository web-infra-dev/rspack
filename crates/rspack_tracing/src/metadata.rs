use crate::Level;

/// Metadata describing a span or event.
///
/// Unlike `tracing_core::Metadata`, this type has no `'static` requirement on
/// the value itself: macros construct it on the stack, so no per-callsite
/// static metadata is emitted.
#[derive(Clone, Copy, Debug)]
pub struct Metadata<'a> {
  name: &'static str,
  target: &'a str,
  level: Level,
  file: &'a str,
  line: u32,
}

impl<'a> Metadata<'a> {
  pub const fn new(
    name: &'static str,
    target: &'a str,
    level: Level,
    file: &'a str,
    line: u32,
  ) -> Self {
    Self {
      name,
      target,
      level,
      file,
      line,
    }
  }

  pub const fn name(&self) -> &'static str {
    self.name
  }

  pub const fn target(&self) -> &'a str {
    self.target
  }

  pub const fn level(&self) -> Level {
    self.level
  }

  pub const fn file(&self) -> &'a str {
    self.file
  }

  pub const fn line(&self) -> u32 {
    self.line
  }
}
