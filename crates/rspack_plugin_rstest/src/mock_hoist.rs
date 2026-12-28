use std::sync::LazyLock;

use rspack_collections::IdentifierSet;
use rspack_core::{
  Compilation, ConcatenatedModule, Module,
  rspack_sources::{BoxSource, ReplaceSource, SourceExt},
};
use rspack_error::Result;
use rspack_util::placeholder::PlaceholderFinder;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use crate::dependency::{MockMethodDependency, MockMethodDependencyTemplate};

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
struct MockFlagPos<'a> {
  request: &'a str,
  content_start: Option<usize>,
  content_with_flag_start: Option<usize>,
  content_end: Option<usize>,
  content_with_flag_end: Option<usize>,
  placeholder_start: Option<usize>,
  placeholder_end: Option<usize>,
}

fn build_hoisted_source(old: &BoxSource) -> Option<BoxSource> {
  let content = old.source().into_string_lossy();
  let mut pos_map: HashMap<&str, MockFlagPos<'_>> = HashMap::default();

  for (range, (hoist_id, request, kind)) in
    RSTEST_FLAG_PLACEHOLDER.find_all(&content, parse_rstest_flag)
  {
    let entry = pos_map.entry(hoist_id).or_default();
    entry.request = request;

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

  if pos_map.is_empty() {
    return None;
  }

  let mut replace: Option<ReplaceSource> = None;
  for pos in pos_map.values() {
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
      let replace = replace.get_or_insert_with(|| ReplaceSource::new(old.clone()));
      let hoisted_content = &content[content_start..content_end];
      replace.replace(
        placeholder_start as u32,
        placeholder_end as u32 + 1, // consider the trailing semicolon
        format!(
          "// [Rstest mock hoist] \"{}\"\n{hoisted_content};\n\n",
          pos.request
        ),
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

  replace.map(SourceExt::boxed)
}

fn module_has_hoisted_mock(module: &dyn Module) -> bool {
  let template_type = MockMethodDependencyTemplate::template_type();
  module
    .build_result()
    .presentational_dependencies
    .iter()
    .any(|dep| {
      dep.dependency_template().as_ref() == Some(&template_type)
        && dep
          .as_any()
          .downcast_ref::<MockMethodDependency>()
          .is_some_and(MockMethodDependency::should_hoist)
    })
}

fn collect_hoisted_module_ids(compilation: &Compilation) -> IdentifierSet {
  let module_graph = compilation.get_module_graph();
  let mut hoisted = IdentifierSet::default();
  let mut concatenated = Vec::new();

  for (id, module) in module_graph.modules() {
    if let Some(concat) = module.downcast_ref::<ConcatenatedModule>() {
      concatenated.push((*id, concat));
    } else if module_has_hoisted_mock(module.as_ref()) {
      hoisted.insert(*id);
    }
  }

  if hoisted.is_empty() {
    return hoisted;
  }

  for (concat_id, concat) in concatenated {
    if concat
      .get_modules()
      .iter()
      .any(|inner| hoisted.contains(&inner.id))
    {
      hoisted.insert(concat_id);
    }
  }

  hoisted
}

pub(crate) fn hoist_chunk_assets(compilation: &mut Compilation) -> Result<()> {
  let hoisted_modules = collect_hoisted_module_ids(compilation);
  if hoisted_modules.is_empty() {
    return Ok(());
  }

  let mut eligible_files: Vec<String> = Vec::new();
  {
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let assets = compilation.assets();
    let mut seen_files: HashSet<&str> = HashSet::default();

    for chunk in compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .values()
    {
      let chunk_has_hoist = chunk_graph
        .get_chunk_modules_identifier(&chunk.ukey())
        .iter()
        .any(|module_id| hoisted_modules.contains(module_id));
      if !chunk_has_hoist {
        continue;
      }

      for file in chunk.files() {
        if let Some(asset) = assets.get(file.as_str())
          // Only handles JavaScript.
          && asset.info.javascript_module.is_some()
          && asset.get_source().is_some()
          && seen_files.insert(file.as_str())
        {
          eligible_files.push(file.clone());
        }
      }
    }
  }

  for file in eligible_files {
    let Some(new_source) = compilation
      .assets()
      .get(file.as_str())
      .and_then(|asset| asset.get_source())
      .and_then(build_hoisted_source)
    else {
      continue;
    };
    compilation.update_asset(file.as_str(), |_, info| Ok((new_source, info)))?;
  }

  Ok(())
}
