//! Write JS directly into the output buffer when no source map is requested.
//! SWC still handles escaping, line breaks and semicolon elision.
use std::io::Result;

use swc_core::{
  common::{BytePos, Span},
  ecma::codegen::text_writer::WriteJs,
};

pub(super) struct PlainWriter<'a> {
  bytes: &'a mut Vec<u8>,
  indent: usize,
  line_start: bool,
}

impl<'a> PlainWriter<'a> {
  pub(super) fn new(bytes: &'a mut Vec<u8>, preamble: &str) -> Self {
    // A preamble is raw text. The first emitted token still starts a line.
    bytes.extend_from_slice(preamble.as_bytes());
    Self {
      bytes,
      indent: 0,
      line_start: true,
    }
  }

  #[inline]
  fn begin_token(&mut self) {
    if self.line_start {
      self.bytes.resize(self.bytes.len() + self.indent, b' ');
      self.line_start = false;
    }
  }

  #[inline]
  fn token(&mut self, text: &str) -> Result<()> {
    if !text.is_empty() {
      self.begin_token();
      self.bytes.extend_from_slice(text.as_bytes());
    }
    Ok(())
  }
}

impl WriteJs for PlainWriter<'_> {
  fn increase_indent(&mut self) -> Result<()> {
    self.indent += 4;
    Ok(())
  }

  fn decrease_indent(&mut self) -> Result<()> {
    self.indent -= 4;
    Ok(())
  }

  fn write_line(&mut self) -> Result<()> {
    if !self.line_start {
      self.bytes.push(b'\n');
      self.line_start = true;
    }
    Ok(())
  }

  fn write_semi(&mut self, _: Option<Span>) -> Result<()> {
    self.begin_token();
    self.bytes.push(b';');
    Ok(())
  }

  fn write_space(&mut self) -> Result<()> {
    self.begin_token();
    self.bytes.push(b' ');
    Ok(())
  }

  // In minified output SWC's `omit_trailing_semi` handles pending semicolons.
  fn write_punct(&mut self, _: Option<Span>, s: &'static str, _: bool) -> Result<()> {
    self.token(s)
  }

  fn write_keyword(&mut self, _: Option<Span>, s: &'static str) -> Result<()> {
    self.token(s)
  }

  fn write_operator(&mut self, _: Option<Span>, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_symbol(&mut self, _: Span, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_lit(&mut self, _: Span, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_str_lit(&mut self, _: Span, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_str(&mut self, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_comment(&mut self, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_param(&mut self, s: &str) -> Result<()> {
    self.token(s)
  }

  fn write_property(&mut self, s: &str) -> Result<()> {
    self.token(s)
  }

  fn care_about_srcmap(&self) -> bool {
    false
  }

  fn add_srcmap(&mut self, _: BytePos) -> Result<()> {
    Ok(())
  }

  fn commit_pending_semi(&mut self) -> Result<()> {
    Ok(())
  }
}
