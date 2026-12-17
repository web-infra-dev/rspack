use std::sync::LazyLock;

use rspack_core::{
  Compilation,
  rspack_sources::{BoxSource, ReplaceSource, SourceExt},
};
use rspack_util::placeholder::PlaceholderFinder;
use rustc_hash::FxHashMap as HashMap;

static RSTEST_FLAG_PLACEHOLDER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new("/* RSTEST:"));

fn parse_rstest_flag(rest: &str) -> Option<(usize, (&str, &str, &str))> {
  let (flag, rest) = rest.split_once(':')?;
  if !matches!(flag, "MOCK" | "UNMOCK" | "MOCKREQUIRE" | "HOISTED") {
    return None;
  }
  let (hoist_id, request_and_type) = rest.split_once(':')?;
  if hoist_id.is_empty() {
    return None;
  }
  for (end, _) in request_and_type.match_indices(" */") {
    let value = &request_and_type[..end];
    if value.contains('\n') {
      break;
    }
    let Some((request, kind)) = value.rsplit_once(':') else {
      continue;
    };
    if matches!(kind, "HOIST_START" | "HOIST_END" | "PLACEHOLDER") {
      let len = flag.len() + 1 + hoist_id.len() + 1 + end + 3;
      return Some((len, (hoist_id, request, kind)));
    }
  }
  None
}

#[derive(Debug, Default)]
struct MockFlagPos {
  request: String,
  content_start: Option<usize>,
  content_with_flag_start: Option<usize>,
  content_end: Option<usize>,
  content_with_flag_end: Option<usize>,
  placeholder_start: Option<usize>,
  placeholder_end: Option<usize>,
}

fn update_source(old: BoxSource, replace_map: &HashMap<String, MockFlagPos>) -> BoxSource {
  let old_source = old.clone();
  let mut replace = ReplaceSource::new(old_source);

  for pos in replace_map.values() {
    if let (Some(placeholder_start), Some(placeholder_end)) =
      (pos.placeholder_start, pos.placeholder_end)
      && let (
        Some(content_start),
        Some(content_end),
        Some(content_with_flag_start),
        Some(content_with_flag_end),
      ) = (
        pos.content_start,
        pos.content_end,
        pos.content_with_flag_start,
        pos.content_with_flag_end,
      )
    {
      let content = &old.source().into_string_lossy()[content_start..content_end];
      replace.replace(
        placeholder_start as u32,
        placeholder_end as u32 + 1, // consider the trailing semicolon
        format!("// [Rstest mock hoist] \"{}\"\n{content};\n\n", pos.request),
        None,
      );
      replace.replace_static(
        content_with_flag_start as u32,
        content_with_flag_end as u32,
        "",
        None,
      );
    }
  }

  replace.boxed()
}

pub(crate) fn hoist_chunk_assets(compilation: &mut Compilation) {
  let mut files = Vec::with_capacity(compilation.build_chunk_graph_artifact.chunk_by_ukey.len());

  for chunk in compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .values()
  {
    for file in chunk.files() {
      files.push(file.clone());
    }
  }

  for file in files {
    let mut pos_map: HashMap<String, MockFlagPos> = HashMap::default();
    let _res = compilation.update_asset(file.as_str(), |old, info| {
      // Only handles JavaScript.
      if info.javascript_module.is_none() {
        return Ok((old, info));
      }

      let content = old.source().into_string_lossy();
      for (range, (hoist_id, request, kind)) in
        RSTEST_FLAG_PLACEHOLDER.find_all(&content, parse_rstest_flag)
      {
        let entry = pos_map.entry(hoist_id.to_string()).or_default();
        entry.request = request.to_string();

        match kind {
          "HOIST_START" => {
            entry.content_with_flag_start = Some(range.start);
            entry.content_start = Some(range.end);
          }
          "HOIST_END" => {
            entry.content_with_flag_end = Some(range.end);
            entry.content_end = Some(range.start);
          }
          "PLACEHOLDER" => {
            entry.placeholder_start = Some(range.start);
            entry.placeholder_end = Some(range.end);
          }
          _ => unreachable!("unknown rstest flag kind"),
        }
      }

      let new = update_source(old, &pos_map);
      Ok((new, info))
    });
  }
}
