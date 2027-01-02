use std::sync::Arc;

use bytes_str::BytesStr;
use rspack_error::Result;
use rspack_sources::{
  MapOptions, Mapping, OriginalLocation, Source, SourceMap, SourceMapSource,
  SourceMapSourceOptions, encode_mappings,
};
use rspack_util::{fx_hash::FxIndexSet, source_map::SourceMapKind};
use rustc_hash::FxHashMap;
use swc_core::{
  common::{
    BytePos, FileName, LineCol, SourceFile, SourceMap as SwcSourceMap,
    comments::{Comments, SingleThreadedComments},
    source_map::{MultiByteChar, SmallPos, SourceFileAnalysis},
    sync::Lrc,
  },
  ecma::{
    ast::{EsVersion, Ident, Program as SwcProgram},
    atoms::Atom,
    codegen::{
      self, Emitter, Node,
      text_writer::{self, WriteJs},
    },
    visit::{Visit, VisitWith, noop_visit_type},
  },
};

use super::{JavaScriptCompiler, TransformOutput, source_map_builder::SourceMapBuilder};

#[derive(Default, Clone, Debug)]
pub struct SourceMapConfig {
  pub source_map_kind: SourceMapKind,
  pub names: FxHashMap<BytePos, Atom>,
}

impl SourceMapConfig {
  pub fn enabled(&self) -> bool {
    self.source_map_kind.source_map()
  }

  fn file_name_to_source(&self, f: &FileName) -> String {
    let f = f.to_string();
    if f.starts_with('<') && f.ends_with('>') {
      f[1..f.len() - 1].to_string()
    } else {
      f
    }
  }

  fn inline_sources_content(&self, _: &FileName) -> bool {
    // Ideally transform should keep the original source via `original_source`, but
    // NormalModule historically wraps loader output with `WithoutOriginalOptions`.
    // Keep the old behavior of carrying it through SWC's inline source content.
    self.source_map_kind.source_map()
  }

  fn emit_columns(&self, _f: &FileName) -> bool {
    self.source_map_kind.emit_columns()
  }

  fn name_for_bytepos(&self, pos: BytePos) -> Option<&Atom> {
    self.names.get(&pos)
  }

  fn skip(&self, f: &FileName) -> bool {
    matches!(f, FileName::Internal(..))
  }

  fn ignore_list(&self, f: &FileName) -> bool {
    matches!(f, FileName::Anon | FileName::Internal(..))
  }
}

pub struct PrintOptions<'a> {
  pub source_len: u32,
  pub source_map: Arc<SwcSourceMap>,
  pub target: EsVersion,
  pub source_map_config: SourceMapConfig,
  pub input_source_map: Option<SourceMap>,
  /// The SWC file that contains all source-backed spans in the program, if known.
  pub single_source_file: Option<&'a SourceFile>,
  pub minify: bool,
  pub comments: &'a SingleThreadedComments,
  pub preamble: &'a str,
  pub ascii_only: bool,
  pub inline_script: bool,
}

impl JavaScriptCompiler {
  pub fn print(&self, node: &SwcProgram, options: PrintOptions<'_>) -> Result<TransformOutput> {
    let PrintOptions {
      source_len,
      source_map,
      target,
      mut source_map_config,
      input_source_map,
      single_source_file,
      minify,
      comments,
      preamble,
      ascii_only,
      inline_script,
    } = options;
    let mut src_map_buf = vec![];

    if source_map_config.enabled() {
      let mut v = IdentCollector {
        names: Default::default(),
      };

      node.visit_with(&mut v);

      // Start on the normal Vec growth sequence using the known identifier count.
      if !v.names.is_empty() {
        src_map_buf.reserve(v.names.len().next_power_of_two());
      }
      source_map_config.names = v.names;
    }

    let comments = {
      let (leading, trailing) = comments.borrow_all();
      (!leading.is_empty() || !trailing.is_empty()).then_some(comments as &dyn Comments)
    };

    let src = {
      let mut buf = Vec::with_capacity(source_len as usize);
      {
        let mut w = text_writer::JsWriter::new(
          source_map.clone(),
          "\n",
          &mut buf,
          source_map_config.enabled().then_some(&mut src_map_buf),
        );

        w.preamble(preamble)?;
        let cfg = codegen::Config::default()
          .with_minify(minify)
          .with_target(target)
          .with_ascii_only(ascii_only)
          .with_inline_script(inline_script);
        let cm = source_map.clone();
        // Reuse the existing Box<JsWriter> specialization for faster emission.
        // Keep dynamic dispatch for minified output to avoid increasing binary size.
        if minify {
          node.emit_with(&mut Emitter {
            cfg,
            comments,
            cm,
            wr: Box::new(text_writer::omit_trailing_semi(w)) as Box<dyn WriteJs>,
          })?;
        } else {
          node.emit_with(&mut Emitter {
            cfg,
            comments,
            cm,
            wr: Box::new(w),
          })?;
        }
      }
      // SAFETY: SWC will emit valid utf8 for sure
      unsafe { String::from_utf8_unchecked(buf) }
    };

    let map = if !source_map_config.enabled() {
      None
    } else if let (Some(map), Some(file)) = (input_source_map.as_ref(), single_source_file)
      && map.source_root().is_none()
    {
      let mut names = FxIndexSet::default();
      let mut mappings = Vec::with_capacity(src_map_buf.len());
      // Minification can leave no mappings. Avoid analyzing the entire input in that case.
      if !src_map_buf.is_empty() {
        let analysis = file.analyze();
        let mut converter = SourceMapPositionConverter::default();
        let mut previous_unnamed = None;
        let mapped = src_map_buf.into_iter().filter_map(|(pos, dst)| {
          if pos.is_reserved_for_comments() || (pos.is_dummy() && dst.line == 0 && dst.col == 0) {
            return None;
          }
          let (line, column) = if pos == BytePos(u32::MAX) {
            (1, 0)
          } else if pos >= file.start_pos && pos <= file.end_pos {
            converter.convert(file, pos, analysis)?
          } else {
            return None;
          };
          let name = source_map_config.names.get(&pos);
          // The standalone SWC map encoder coalesces adjacent unnamed mappings
          // to the same input position on a generated line.
          let unnamed = name.is_none().then_some((dst.line, line, column));
          if unnamed.is_some() && unnamed == previous_unnamed {
            return None;
          }
          previous_unnamed = unnamed;
          Some(Mapping {
            generated_line: dst.line + 1,
            generated_column: dst.col,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: line,
              original_column: column,
              name_index: name.map(|name| names.insert_full(name).0 as u32),
            }),
          })
        });
        mapped.for_each(|mapping| mappings.push(mapping));
      }
      Some(map.compose(
        mappings.into_iter(),
        names.into_iter().map(|name| BytesStr::from_str_slice(name)),
      ))
    } else {
      build_rspack_source_map(
        &source_map,
        &src_map_buf,
        input_source_map,
        &source_map_config,
        &src,
      )
    };

    Ok(TransformOutput {
      code: src,
      map,
      diagnostics: Default::default(),
    })
  }
}

fn build_rspack_source_map(
  swc_cm: &SwcSourceMap,
  mappings: &[(BytePos, LineCol)],
  input_source_map: Option<SourceMap>,
  config: &SourceMapConfig,
  generated_code: &str,
) -> Option<SourceMap> {
  let mut builder = SourceMapBuilder::default();

  let mut cur_file: Option<Lrc<SourceFile>> = None;
  let mut cur_src_id = 0u32;
  let mut prev_dst_line = u32::MAX;
  let mut position_converter = SourceMapPositionConverter::default();

  let mappings = mappings.iter().filter_map(|(raw_pos, lc)| {
    let pos = *raw_pos;

    if pos.is_reserved_for_comments() {
      return None;
    }

    if lc.line == 0 && lc.col == 0 && pos.is_dummy() {
      return None;
    }

    if pos == BytePos(u32::MAX) {
      return Some(Mapping {
        generated_line: lc.line + 1,
        generated_column: lc.col,
        original: Some(OriginalLocation {
          source_index: cur_src_id,
          original_line: 1,
          original_column: 0,
          name_index: None,
        }),
      });
    }

    let file = match cur_file {
      Some(ref file) if file.start_pos <= *raw_pos && *raw_pos < file.end_pos => file,
      _ => {
        let file = swc_cm.try_lookup_source_file(*raw_pos).ok().flatten()?;
        if config.skip(&file.name) {
          return None;
        }

        cur_src_id = builder.add_source(
          config.file_name_to_source(&file.name).into(),
          config
            .inline_sources_content(&file.name)
            .then(|| file.src.clone()),
        );
        if input_source_map.is_none() && config.ignore_list(&file.name) {
          builder.add_to_ignore_list(cur_src_id);
        }

        cur_file = Some(file);
        cur_file.as_ref().expect("source file was just set")
      }
    };

    if !config.emit_columns(&file.name) && lc.line == prev_dst_line {
      return None;
    }

    let (original_line, original_column) = position_converter.convert(file, pos, file.analyze())?;

    let name_index = config
      .name_for_bytepos(pos)
      .map(|name| builder.add_name(name));

    prev_dst_line = lc.line;
    Some(Mapping {
      generated_line: lc.line + 1,
      generated_column: lc.col,
      original: Some(OriginalLocation {
        source_index: cur_src_id,
        original_line,
        original_column,
        name_index,
      }),
    })
  });

  let mappings = encode_mappings(mappings);
  let intermediate_map = builder.into_source_map(mappings);
  if let Some(input_source_map) = input_source_map {
    let name = intermediate_map
      .get_source(0)
      .map_or_default(ToString::to_string);
    SourceMapSource::new(SourceMapSourceOptions {
      value: generated_code.to_string(),
      name,
      source_map: intermediate_map,
      original_source: None,
      inner_source_map: Some(input_source_map),
      remove_original_source: true,
    })
    .map(&MapOptions::new(config.source_map_kind.emit_columns()))
  } else {
    Some(intermediate_map)
  }
}

#[derive(Default)]
struct SourceMapPositionConverter {
  state: Option<SourceMapPositionState>,
}

struct SourceMapPositionState {
  file_start: BytePos,
  line: u32,
  line_start: BytePos,
  line_end: BytePos,
  pos: BytePos,
  utf8_to_utf16_diff: u32,
  line_utf8_to_utf16_diff: u32,
  multibyte_index: usize,
}

impl SourceMapPositionConverter {
  /// Converts SWC UTF-8 byte positions to source-map positions. The source map
  /// specification requires columns to use zero-based UTF-16 code units.
  fn convert(
    &mut self,
    file: &SourceFile,
    pos: BytePos,
    analysis: &SourceFileAnalysis,
  ) -> Option<(u32, u32)> {
    // Between the previous position and the next multibyte character
    // every byte advances the UTF-16 column by one. Keep the cursor at
    // the last fully converted position.
    if let Some(state) = &self.state
      && state.file_start == file.start_pos
      && state.line_start <= pos
      && pos < state.line_end
      && pos >= state.pos
      && analysis
        .multibyte_chars
        .get(state.multibyte_index)
        .is_none_or(|c| c.pos >= pos)
    {
      let column = (pos.0 - state.line_start.0).checked_sub(
        state
          .utf8_to_utf16_diff
          .checked_sub(state.line_utf8_to_utf16_diff)?,
      )?;
      return Some((state.line + 1, column));
    }
    let (line, line_start, line_end) = match &self.state {
      Some(state)
        if state.file_start == file.start_pos
          && state.line_start <= pos
          && pos < state.line_end =>
      {
        (state.line, state.line_start, state.line_end)
      }
      Some(state)
        if state.file_start == file.start_pos
          && pos >= state.line_end
          && let Some(&end) = analysis.lines.get(state.line as usize + 2)
          && pos < end =>
      {
        (state.line + 1, state.line_end, end)
      }
      _ => {
        let lines = &analysis.lines;
        let line = lines
          .partition_point(|&start| start <= pos)
          .checked_sub(1)?;
        let line_start = lines[line];
        let line_end = lines.get(line + 1).copied().unwrap_or(file.end_pos);
        debug_assert!(
          u32::try_from(line).is_ok(),
          "{}: line index {line} exceeds u32::MAX",
          file.name,
        );
        let line = line as u32;
        (line, line_start, line_end)
      }
    };
    debug_assert!(
      line_start <= pos && pos <= line_end,
      "{}: bpos = {:?}; line bounds = {:?}..{:?};",
      file.name,
      pos,
      line_start,
      line_end,
    );

    let source_pos = pos.to_u32().checked_sub(file.start_pos.to_u32())? as usize;
    if !file.src.is_char_boundary(source_pos) {
      return None;
    }

    let multibyte_chars = &analysis.multibyte_chars;
    let (mut state_pos, mut utf8_to_utf16_diff, mut multibyte_index) = match &self.state {
      Some(state) if state.file_start == file.start_pos => {
        (state.pos, state.utf8_to_utf16_diff, state.multibyte_index)
      }
      _ => (file.start_pos, 0, 0),
    };

    let line_utf8_to_utf16_diff = match &self.state {
      Some(state) if state.file_start == file.start_pos && state.line_start == line_start => {
        state.line_utf8_to_utf16_diff
      }
      _ => {
        Self::move_to(
          multibyte_chars,
          line_start,
          &mut state_pos,
          &mut utf8_to_utf16_diff,
          &mut multibyte_index,
        )?;
        utf8_to_utf16_diff
      }
    };
    Self::move_to(
      multibyte_chars,
      pos,
      &mut state_pos,
      &mut utf8_to_utf16_diff,
      &mut multibyte_index,
    )?;

    let byte_column = pos.to_u32().checked_sub(line_start.to_u32())?;
    let column =
      byte_column.checked_sub(utf8_to_utf16_diff.checked_sub(line_utf8_to_utf16_diff)?)?;

    self.state = Some(SourceMapPositionState {
      file_start: file.start_pos,
      line,
      line_start,
      line_end,
      pos,
      utf8_to_utf16_diff,
      line_utf8_to_utf16_diff,
      multibyte_index,
    });
    Some((line + 1, column))
  }

  fn move_to(
    multibyte_chars: &[MultiByteChar],
    target: BytePos,
    pos: &mut BytePos,
    utf8_to_utf16_diff: &mut u32,
    multibyte_index: &mut usize,
  ) -> Option<()> {
    if *pos <= target {
      while let Some(multibyte_char) = multibyte_chars.get(*multibyte_index) {
        if multibyte_char.pos >= target {
          break;
        }
        *utf8_to_utf16_diff =
          utf8_to_utf16_diff.checked_add(multibyte_char.byte_to_char_diff() as u32)?;
        *multibyte_index += 1;
      }
    } else {
      while let Some(index) = multibyte_index.checked_sub(1) {
        let multibyte_char = &multibyte_chars[index];
        if multibyte_char.pos < target {
          break;
        }
        *utf8_to_utf16_diff =
          utf8_to_utf16_diff.checked_sub(multibyte_char.byte_to_char_diff() as u32)?;
        *multibyte_index = index;
      }
    }
    *pos = target;
    Some(())
  }
}

#[cfg(feature = "codspeed")]
#[doc(hidden)]
pub fn benchmark_source_map_position_conversion(file: &SourceFile, positions: &[BytePos]) -> u64 {
  let mut converter = SourceMapPositionConverter::default();
  let analysis = file.analyze();
  positions.iter().fold(0, |checksum, &pos| {
    let (line, column) = converter
      .convert(file, pos, analysis)
      .expect("benchmark positions should be valid");
    checksum.wrapping_add((u64::from(line) << 32) | u64::from(column))
  })
}

struct IdentCollector {
  pub names: FxHashMap<BytePos, Atom>,
}

impl Visit for IdentCollector {
  noop_visit_type!();

  fn visit_ident(&mut self, ident: &Ident) {
    self.names.insert(ident.span.lo, ident.sym.clone());
  }
}
