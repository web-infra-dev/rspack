use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  Chunk, ChunkGroupUkey, ChunkUkey, Compilation, CompilationId, CompilationParams,
  CompilerCompilation, ModuleIdentifier, Plugin,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_plugin_css::{
  CssPlugin,
  plugin::{CssModulesOrderModules, CssModulesOrderedModules},
};
use rspack_plugin_split_chunks::{SplitChunksPlugin, SplitChunksSeparateCssSourceTypes};
use rustc_hash::FxHashSet;

#[derive(Debug, Default)]
pub struct LegacyCssChunkingPluginOptions {
  pub ignore_order: bool,
}

#[plugin]
#[derive(Debug)]
pub struct LegacyCssChunkingPlugin {
  options: LegacyCssChunkingPluginOptions,
}

impl LegacyCssChunkingPlugin {
  pub fn new(options: LegacyCssChunkingPluginOptions) -> Self {
    Self::new_inner(options)
  }
}

struct LegacyOrderConflict {
  chunk: ChunkUkey,
  fallback_module: ModuleIdentifier,
  reasons: Vec<(ModuleIdentifier, Option<String>, Option<String>)>,
}

// Port from mini-css-extract-plugin / PluginCssExtract::sort_modules.
fn sort_modules_extract_compat(
  chunk: &Chunk,
  module_ids: &[ModuleIdentifier],
  compilation: &Compilation,
  ignore_order: bool,
) -> (Vec<ModuleIdentifier>, Vec<LegacyOrderConflict>) {
  if module_ids.is_empty() {
    return (vec![], vec![]);
  }

  let mut sorted_input = module_ids.to_vec();
  sorted_input.sort_unstable();

  let mut module_deps_reasons: IdentifierMap<IdentifierMap<FxHashSet<ChunkGroupUkey>>> =
    sorted_input
      .iter()
      .map(|m| (*m, Default::default()))
      .collect();
  let mut module_dependencies: IdentifierMap<IdentifierSet> = sorted_input
    .iter()
    .map(|m| (*m, IdentifierSet::default()))
    .collect();

  let mut groups = chunk.groups().iter().copied().collect::<Vec<_>>();
  groups.sort_by(|a, b| {
    let a = compilation
      .build_chunk_graph_artifact
      .chunk_group_by_ukey
      .expect_get(a);
    let b = compilation
      .build_chunk_graph_artifact
      .chunk_group_by_ukey
      .expect_get(b);
    match a.index.cmp(&b.index) {
      std::cmp::Ordering::Equal => a.ukey.cmp(&b.ukey),
      order_res => order_res,
    }
  });

  let mut reachable_modules = IdentifierSet::default();
  let mut modules_by_chunk_group = groups
    .iter()
    .map(|chunk_group| {
      let chunk_group = compilation
        .build_chunk_graph_artifact
        .chunk_group_by_ukey
        .expect_get(chunk_group);
      let mut sorted_module = sorted_input
        .iter()
        .filter_map(|id| {
          chunk_group
            .module_post_order_index(id)
            .map(|idx| (*id, idx))
        })
        .collect::<Vec<_>>();

      sorted_module.sort_by(|(id1, idx1), (id2, idx2)| idx2.cmp(idx1).then_with(|| id1.cmp(id2)));

      for (i, (module, _)) in sorted_module.iter().enumerate() {
        reachable_modules.insert(*module);
        let set = module_dependencies
          .get_mut(module)
          .expect("should have module before");
        let reasons = module_deps_reasons
          .get_mut(module)
          .expect("should have module dep reason");

        for &(dep_module, _) in sorted_module.iter().skip(i + 1) {
          set.insert(dep_module);
          reasons
            .entry(dep_module)
            .or_default()
            .insert(chunk_group.ukey);
        }
      }

      sorted_module
    })
    .collect::<Vec<Vec<(ModuleIdentifier, u32)>>>();

  let mut used_modules: IdentifierSet = Default::default();
  let mut result: Vec<ModuleIdentifier> = Vec::with_capacity(sorted_input.len());
  let mut conflicts: Vec<LegacyOrderConflict> = Vec::new();

  while used_modules.len() < reachable_modules.len() {
    let mut success = false;
    let mut best_match: Option<Vec<ModuleIdentifier>> = None;
    let mut best_match_deps: Option<Vec<ModuleIdentifier>> = None;

    for list in &mut modules_by_chunk_group {
      while !list.is_empty()
        && used_modules.contains(&list.last().expect("should have list item").0)
      {
        list.pop();
      }

      if !list.is_empty() {
        let module = list.last().expect("should have item").0;
        let deps = module_dependencies.get(&module).expect("should have deps");
        let failed_deps = deps
          .iter()
          .filter(|dep| !used_modules.contains(dep))
          .copied()
          .collect::<Vec<_>>();
        let failed_count = failed_deps.len();

        if best_match_deps
          .as_ref()
          .is_none_or(|best| best.len() > failed_count)
        {
          best_match = Some(list.iter().map(|(id, _)| *id).collect());
          best_match_deps = Some(failed_deps);
        }

        if failed_count == 0 {
          list.pop();
          used_modules.insert(module);
          result.push(module);
          success = true;
          break;
        }
      }
    }

    if !success {
      let mut best_match = best_match.expect("should have best match");
      let best_match_deps = best_match_deps.expect("should have best match");
      let fallback_module = best_match.pop().expect("should have best match");
      if !ignore_order {
        let reasons = module_deps_reasons
          .get(&fallback_module)
          .expect("should have dep reason");

        let new_conflict = LegacyOrderConflict {
          chunk: chunk.ukey(),
          fallback_module,
          reasons: best_match_deps
            .into_iter()
            .map(|m| {
              let good_reasons_map = module_deps_reasons.get(&m);
              let good_reasons = good_reasons_map.and_then(|reasons| reasons.get(&fallback_module));

              let failed_chunk_groups = reasons.get(&m).map(|reasons| {
                reasons
                  .iter()
                  .filter_map(|cg| {
                    compilation
                      .build_chunk_graph_artifact
                      .chunk_group_by_ukey
                      .expect_get(cg)
                      .name()
                  })
                  .collect::<Vec<_>>()
                  .join(",")
              });

              let good_chunk_groups = good_reasons.map(|reasons| {
                reasons
                  .iter()
                  .filter_map(|cg| {
                    compilation
                      .build_chunk_graph_artifact
                      .chunk_group_by_ukey
                      .expect_get(cg)
                      .name()
                  })
                  .collect::<Vec<_>>()
                  .join(", ")
              });

              (m, failed_chunk_groups, good_chunk_groups)
            })
            .collect(),
        };
        conflicts.push(new_conflict);
      }

      used_modules.insert(fallback_module);
      result.push(fallback_module);
    }
  }

  for id in sorted_input {
    if !used_modules.contains(&id) {
      result.push(id);
    }
  }

  (result, conflicts)
}

fn build_conflict_diagnostic(
  conflict: LegacyOrderConflict,
  compilation: &Compilation,
  output_path: &str,
) -> Diagnostic {
  let module_graph = compilation.get_module_graph();
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(&conflict.chunk);
  let fallback_module = module_graph
    .module_by_identifier(&conflict.fallback_module)
    .expect("should have module");

  let mut diagnostic = Diagnostic::warn(
    "Conflicting order".into(),
    format!(
      "chunk {} [LegacyCssChunkingPlugin]\nConflicting order. Following module has been added:\n * {}\ndespite it was not able to fulfill desired ordering with these modules:\n{}",
      chunk
        .name()
        .or_else(|| chunk.id().map(|id| id.as_str()))
        .unwrap_or_default(),
      fallback_module.readable_identifier(&compilation.options.context),
      conflict
        .reasons
        .iter()
        .map(|(m, failed_reasons, good_reasons)| {
          let m = module_graph
            .module_by_identifier(m)
            .expect("should have module");
          format!(
            " * {}\n  - couldn't fulfill desired order of chunk group(s) {}{}",
            m.readable_identifier(&compilation.options.context),
            failed_reasons.as_ref().map_or_default(|s| s.as_str()),
            good_reasons.as_ref().map_or_default(|s| format!(
              "\n  - while fulfilling desired order of chunk group(s) {}",
              s.as_str()
            )),
          )
        })
        .collect::<Vec<_>>()
        .join("\n")
    ),
  );
  diagnostic.file = Some(output_path.to_owned().into());
  diagnostic.chunk = Some(chunk.ukey().as_u32());
  diagnostic
}

#[plugin_hook(CompilerCompilation for LegacyCssChunkingPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  {
    let css_hooks = CssPlugin::get_compilation_hooks_mut(compilation.id());
    css_hooks
      .borrow_mut()
      .order_modules
      .tap(order_modules::new(self));
  }

  {
    let split_chunks_hooks = SplitChunksPlugin::get_compilation_hooks_mut(compilation.id());
    let mut split_chunks_hooks = split_chunks_hooks.write().await;
    split_chunks_hooks
      .separate_css_source_types
      .tap(separate_css_source_types::new(self));
  }

  Ok(())
}

#[plugin_hook(CssModulesOrderModules for LegacyCssChunkingPlugin, tracing = false)]
async fn order_modules(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  css_import_modules: &[ModuleIdentifier],
  css_modules: &[ModuleIdentifier],
  output_path: Option<&str>,
) -> Result<Option<CssModulesOrderedModules>> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);

  let (mut ordered_imports, mut import_conflicts) = sort_modules_extract_compat(
    chunk,
    css_import_modules,
    compilation,
    self.options.ignore_order,
  );
  let (mut ordered_css, css_conflicts) =
    sort_modules_extract_compat(chunk, css_modules, compilation, self.options.ignore_order);

  ordered_imports.append(&mut ordered_css);
  import_conflicts.extend(css_conflicts);

  let conflict_hash_ids = import_conflicts
    .iter()
    .map(|conflict| conflict.fallback_module)
    .collect();

  let diagnostics = if let Some(output_path) = output_path {
    import_conflicts
      .into_iter()
      .map(|conflict| build_conflict_diagnostic(conflict, compilation, output_path))
      .collect()
  } else {
    Vec::new()
  };

  Ok(Some(CssModulesOrderedModules {
    modules: ordered_imports,
    diagnostics,
    conflict_hash_ids,
  }))
}

#[plugin_hook(SplitChunksSeparateCssSourceTypes for LegacyCssChunkingPlugin, tracing = false)]
async fn separate_css_source_types(&self, _compilation: &Compilation) -> Result<Option<bool>> {
  Ok(Some(true))
}

impl Plugin for LegacyCssChunkingPlugin {
  fn name(&self) -> &'static str {
    "rspack.LegacyCssChunkingPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    Ok(())
  }

  fn clear_cache(&self, id: CompilationId) {
    CssPlugin::clear_compilation_hooks(id);
    SplitChunksPlugin::clear_compilation_hooks(id);
  }
}
