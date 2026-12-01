#![allow(clippy::comparison_chain)]
mod drive;
mod impl_plugin_for_css_plugin;
use std::cmp::{self, Reverse};

pub use drive::*;
use rspack_collections::IdentifierSet;
use rspack_core::{
  AssetInfo, Chunk, ChunkUkey, Compilation, DependencyId, ImportSpec, Module, ModuleGraph,
  ModuleIdentifier, ModuleType, PathData, SourceType, compare_modules_by_identifier,
  get_css_chunk_filename_template, render_imports,
  rspack_sources::{ConcatSource, RawStringSource},
};
use rspack_error::Result;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_hook::plugin;
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;
use rspack_plugin_runtime::{chunk_has_css, get_chunk_output_name, get_relative_path};
use rspack_util::{fx_hash::FxHashSet, json_stringify_str};

use crate::parser_and_generator::CSS_CONCATENATION_BAILOUT_REASON;

#[plugin]
#[derive(Debug, Default)]
pub struct CssPlugin;

#[derive(Debug)]
pub struct CssOrderConflicts {
  pub chunk: ChunkUkey,
  pub failed_module: ModuleIdentifier,
  pub selected_module: ModuleIdentifier,
}

struct CssChunkWalkFrame {
  dependencies: std::vec::IntoIter<DependencyId>,
  exit_chunk: Option<ChunkUkey>,
}

impl CssPlugin {
  pub fn is_css_module_type(module_type: &ModuleType) -> bool {
    matches!(
      module_type,
      ModuleType::Css | ModuleType::CssAuto | ModuleType::CssModule | ModuleType::CssGlobal
    )
  }

  pub fn module_has_css(module: &dyn Module, module_graph: &ModuleGraph) -> bool {
    module
      .source_types(module_graph)
      .iter()
      .any(|t| matches!(t, SourceType::Css | SourceType::CssImport))
  }

  pub fn chunk_has_css(chunk_ukey: &ChunkUkey, compilation: &Compilation) -> bool {
    chunk_has_css(chunk_ukey, compilation)
      || compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .has_chunk_module_by_source_type(
          chunk_ukey,
          SourceType::CssImport,
          compilation.get_module_graph(),
        )
  }

  pub fn is_css_concatenation_bailout(
    module: &dyn Module,
    module_graph: &ModuleGraph,
    bailout_reason: &str,
  ) -> bool {
    bailout_reason == CSS_CONCATENATION_BAILOUT_REASON
      && Self::is_css_module_type(module.module_type())
      && module
        .source_types(module_graph)
        .contains(&SourceType::JavaScript)
  }

  fn chunk_filename_path_data<'a>(chunk: &'a Chunk, compilation: &'a Compilation) -> PathData<'a> {
    PathData::default()
      .chunk(chunk.ukey(), compilation)
      .chunk_id_optional(chunk.id().map(|id| id.as_str()))
      .chunk_hash_optional(chunk.rendered_hash(
        &compilation.chunk_hashes_artifact,
        compilation.options.output.hash_digest_length,
      ))
      .chunk_name_optional(chunk.name_for_filename_template())
      .content_hash_optional(chunk.rendered_content_hash_by_source_type(
        &compilation.chunk_hashes_artifact,
        &SourceType::Css,
        compilation.options.output.hash_digest_length,
      ))
      .runtime(chunk.runtime().as_str())
  }

  pub async fn get_chunk_filename_with_info(
    chunk: &Chunk,
    compilation: &Compilation,
    asset_info: &mut AssetInfo,
  ) -> Result<String> {
    let filename_template = get_css_chunk_filename_template(
      chunk,
      &compilation.options.output,
      &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
    );
    compilation
      .get_path_with_info(
        filename_template,
        Self::chunk_filename_path_data(chunk, compilation),
        asset_info,
      )
      .await
  }

  pub async fn get_chunk_filename(chunk: &Chunk, compilation: &Compilation) -> Result<String> {
    let filename_template = get_css_chunk_filename_template(
      chunk,
      &compilation.options.output,
      &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
    );
    compilation
      .get_path(
        filename_template,
        Self::chunk_filename_path_data(chunk, compilation),
      )
      .await
  }

  pub async fn get_relative_css_chunk_path(
    base_output_name: &str,
    css_chunk_ukey: &ChunkUkey,
    compilation: &Compilation,
  ) -> Result<String> {
    let css_chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(css_chunk_ukey);
    let css_output_name = Self::get_chunk_filename(css_chunk, compilation).await?;
    Ok(get_relative_path(base_output_name, &css_output_name))
  }

  pub fn get_initial_css_chunks(
    chunk_ukey: &ChunkUkey,
    compilation: &Compilation,
  ) -> Vec<ChunkUkey> {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey);
    chunk
      .get_all_initial_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      .into_iter()
      .filter(|c| Self::chunk_has_css(c, compilation))
      .collect()
  }

  pub async fn render_chunk_css_imports(
    chunk_ukey: &ChunkUkey,
    css_chunks: &[ChunkUkey],
    compilation: &Compilation,
    is_esm: bool,
  ) -> Result<Option<ConcatSource>> {
    if css_chunks.is_empty() {
      return Ok(None);
    }
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey);
    let base_output_name = get_chunk_output_name(chunk, compilation).await?;
    let mut source = ConcatSource::default();
    let side_effect_import = ImportSpec::default();
    for css_chunk_ukey in css_chunks {
      let relative_path =
        Self::get_relative_css_chunk_path(&base_output_name, css_chunk_ukey, compilation).await?;
      let stmt = if is_esm {
        render_imports(&relative_path, None, &side_effect_import)
      } else {
        format!("require({});\n", json_stringify_str(&relative_path))
      };
      source.add(RawStringSource::from(stmt));
    }
    Ok(Some(source))
  }

  pub fn update_hash_for_css_chunks(
    chunk_ukey: &ChunkUkey,
    css_chunks: &[ChunkUkey],
    compilation: &Compilation,
    hasher: &mut RspackHasher,
  ) {
    if css_chunks.is_empty() {
      return;
    }
    "css-chunk-imports".hash(hasher);
    for css_chunk_ukey in css_chunks {
      let css_chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(css_chunk_ukey);
      css_chunk.id().map(|id| id.as_str()).hash(hasher);
      css_chunk.name_for_filename_template().hash(hasher);
      let template = get_css_chunk_filename_template(
        css_chunk,
        &compilation.options.output,
        &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
      );
      template.hash(hasher);
      if css_chunk_ukey != chunk_ukey
        && (template.has_hash_placeholder()
          || template.has_content_hash_placeholder()
          || template
            .template()
            .is_some_and(|tpl| tpl.contains("[chunkhash")))
      {
        css_chunk.update_hash(hasher, compilation);
      }
    }
  }

  pub fn get_chunk_css_modules_in_order<'a>(
    chunk: &Chunk,
    compilation: &'a Compilation,
  ) -> (Vec<&'a dyn Module>, Option<Vec<CssOrderConflicts>>) {
    let module_graph = compilation.get_module_graph();
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let css_import_modules = chunk_graph.get_chunk_modules_by_source_type(
      &chunk.ukey(),
      SourceType::CssImport,
      module_graph,
    );
    let css_modules =
      chunk_graph.get_chunk_modules_by_source_type(&chunk.ukey(), SourceType::Css, module_graph);
    Self::get_ordered_chunk_css_modules(chunk, compilation, css_import_modules, css_modules)
  }

  fn ordered_css_outgoing_deps(
    module_graph: &ModuleGraph,
    module_id: &ModuleIdentifier,
  ) -> std::vec::IntoIter<DependencyId> {
    let mut dependencies = module_graph
      .get_outgoing_deps_in_order(module_id)
      .filter_map(|id| {
        let dependency = module_graph.dependency_by_id(id);
        Some((dependency.source_order()?, *id))
      })
      .collect::<Vec<_>>();
    dependencies.sort_by_key(|(order, _)| *order);
    dependencies
      .into_iter()
      .map(|(_, id)| id)
      .collect::<Vec<_>>()
      .into_iter()
  }

  fn push_css_chunk_walk_frames(
    chunk_ukey: ChunkUkey,
    compilation: &Compilation,
    visited_modules: &mut IdentifierSet,
    stack: &mut Vec<CssChunkWalkFrame>,
    result: &mut Vec<ChunkUkey>,
  ) {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&chunk_ukey);
    let (css_modules, _) = Self::get_chunk_css_modules_in_order(chunk, compilation);
    if css_modules.is_empty() {
      return;
    }

    let module_graph = compilation.get_module_graph();
    let mut pushed = false;
    for module in css_modules.into_iter().rev() {
      let module_id = module.identifier();
      if visited_modules.insert(module_id) {
        stack.push(CssChunkWalkFrame {
          dependencies: Self::ordered_css_outgoing_deps(module_graph, &module_id),
          exit_chunk: (!pushed).then_some(chunk_ukey),
        });
        pushed = true;
      }
    }
    if !pushed {
      result.push(chunk_ukey);
    }
  }

  fn drain_css_chunk_walk(
    current_chunk: ChunkUkey,
    compilation: &Compilation,
    visited_modules: &mut IdentifierSet,
    visited_chunks: &mut FxHashSet<ChunkUkey>,
    stack: &mut Vec<CssChunkWalkFrame>,
    result: &mut Vec<ChunkUkey>,
  ) {
    let module_graph = compilation.get_module_graph();
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;

    while let Some(frame) = stack.last_mut() {
      let Some(dependency_id) = frame.dependencies.next() else {
        let exit_chunk = frame.exit_chunk;
        stack.pop();
        if let Some(chunk_ukey) = exit_chunk {
          result.push(chunk_ukey);
        }
        continue;
      };
      let Some(connection) = module_graph.connection_by_dependency_id(&dependency_id) else {
        continue;
      };
      if !connection.is_target_active(
        module_graph,
        None,
        &compilation.module_graph_cache_artifact,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        &compilation.exports_info_artifact,
      ) {
        continue;
      }
      let target = connection.module_identifier();
      let Some(target_chunks) = chunk_graph.try_get_module_chunks(target) else {
        continue;
      };
      if target_chunks.len() != 1 {
        continue;
      }
      let Some(&target_chunk) = target_chunks.iter().next() else {
        continue;
      };

      if target_chunk != current_chunk {
        if !chunk_has_js(&target_chunk, compilation) && visited_chunks.insert(target_chunk) {
          Self::push_css_chunk_walk_frames(
            target_chunk,
            compilation,
            visited_modules,
            stack,
            result,
          );
        }
      } else if let Some(target_module) = module_graph.module_by_identifier(target)
        && !target_module
          .source_types(module_graph)
          .contains(&SourceType::JavaScript)
        && Self::module_has_css(target_module.as_ref(), module_graph)
        && visited_modules.insert(*target)
      {
        stack.push(CssChunkWalkFrame {
          dependencies: Self::ordered_css_outgoing_deps(module_graph, target),
          exit_chunk: None,
        });
      }
    }
  }

  pub fn collect_css_chunk_imports_for_module(
    current_chunk: ChunkUkey,
    module_id: ModuleIdentifier,
    compilation: &Compilation,
    visited_modules: &mut IdentifierSet,
    visited_chunks: &mut FxHashSet<ChunkUkey>,
  ) -> Vec<ChunkUkey> {
    let mut result = Vec::new();
    let mut stack = Vec::new();
    if visited_modules.insert(module_id) {
      let module_graph = compilation.get_module_graph();
      stack.push(CssChunkWalkFrame {
        dependencies: Self::ordered_css_outgoing_deps(module_graph, &module_id),
        exit_chunk: Some(current_chunk),
      });
      Self::drain_css_chunk_walk(
        current_chunk,
        compilation,
        visited_modules,
        visited_chunks,
        &mut stack,
        &mut result,
      );
    } else {
      result.push(current_chunk);
    }
    result
  }

  pub fn collect_css_chunk_imports_for_chunk(
    current_chunk: ChunkUkey,
    target_chunk: ChunkUkey,
    compilation: &Compilation,
    visited_modules: &mut IdentifierSet,
    visited_chunks: &mut FxHashSet<ChunkUkey>,
  ) -> Vec<ChunkUkey> {
    if target_chunk != current_chunk && !visited_chunks.insert(target_chunk) {
      return Vec::new();
    }
    let mut result = Vec::new();
    let mut stack = Vec::new();
    Self::push_css_chunk_walk_frames(
      target_chunk,
      compilation,
      visited_modules,
      &mut stack,
      &mut result,
    );
    Self::drain_css_chunk_walk(
      current_chunk,
      compilation,
      visited_modules,
      visited_chunks,
      &mut stack,
      &mut result,
    );
    result
  }

  pub(crate) fn get_ordered_chunk_css_modules<'a>(
    chunk: &Chunk,
    compilation: &Compilation,
    mut css_import_modules: Vec<&'a dyn Module>,
    mut css_modules: Vec<&'a dyn Module>,
  ) -> (Vec<&'a dyn Module>, Option<Vec<CssOrderConflicts>>) {
    css_import_modules.sort_unstable_by_key(|module| module.identifier());
    let (mut external_css_modules, conflicts_external) =
      Self::get_modules_in_order(chunk, css_import_modules, compilation);

    css_modules.sort_unstable_by_key(|module| module.identifier());
    let (mut css_modules, conflicts) = Self::get_modules_in_order(chunk, css_modules, compilation);

    external_css_modules.append(&mut css_modules);

    let conflicts = match (conflicts_external, conflicts) {
      (Some(a), None) => Some(a),
      (None, Some(b)) => Some(b),
      (Some(mut a), Some(mut b)) => {
        a.append(&mut b);
        Some(a)
      }
      (None, None) => None,
    };

    (external_css_modules, conflicts)
  }

  pub fn get_modules_in_order<'module>(
    chunk: &Chunk,
    modules: Vec<&'module dyn Module>,
    compilation: &Compilation,
  ) -> (Vec<&'module dyn Module>, Option<Vec<CssOrderConflicts>>) {
    // Align with https://github.com/webpack/webpack/blob/8241da7f1e75c5581ba535d127fa66aeb9eb2ac8/lib/css/CssModulesPlugin.js#L269
    if modules.is_empty() {
      return (vec![], None);
    };

    // Get ordered list of modules per chunk group

    let mut modules_by_chunk_group = chunk
      .groups()
      .iter()
      .map(|group| {
        compilation
          .build_chunk_graph_artifact
          .chunk_group_by_ukey
          .expect_get(group)
      })
      .map(|chunk_group| {
        let mut indexed_modules = modules
          .iter()
          .copied()
          .filter_map(|module| {
            // ->: import
            // For A -> B -> C, the pre order is A: 0, B: 1, C: 2.
            // The post order is A: 2, B: 1, C: 0.
            chunk_group
              .module_post_order_index(&module.identifier())
              .map(|index| (index, module))
          })
          .collect::<Vec<_>>();

        // After sort, we get a list [A, B, C].
        // Lists are in reverse order to allow to use `.pop()`
        let sorted_modules = {
          indexed_modules.sort_by_key(|item| Reverse(item.0));
          indexed_modules
            .into_iter()
            .map(|item| item.1)
            .collect::<Vec<_>>()
        };

        SortedModules {
          set: sorted_modules.iter().map(|m| m.identifier()).collect(),
          list: sorted_modules,
        }
      })
      .collect::<Vec<_>>();

    if modules_by_chunk_group.len() == 1 {
      let mut ret = modules_by_chunk_group
        .into_iter()
        .next()
        .expect("must have one")
        .list;
      ret.reverse();
      return (ret, None);
    };

    modules_by_chunk_group.sort_unstable_by(compare_module_lists);

    let mut final_modules: Vec<&'module dyn Module> = vec![];
    let mut conflicts: Option<Vec<CssOrderConflicts>> = None;

    loop {
      let mut failed_modules: IdentifierSet = Default::default();
      if modules_by_chunk_group[0].list.is_empty() {
        // done, everything empty
        break;
      }
      let mut selected_module = *modules_by_chunk_group[0]
        .list
        .last()
        .expect("list should not be empty");
      let mut has_failed = None;
      'outer: loop {
        for SortedModules { set, list } in &modules_by_chunk_group {
          if list.is_empty() {
            continue;
          }
          let last_module = *list.last().expect("list should not be empty");
          if last_module.identifier() == selected_module.identifier() {
            continue;
          }
          if !set.contains(&selected_module.identifier()) {
            continue;
          }
          failed_modules.insert(selected_module.identifier());
          if failed_modules.contains(&last_module.identifier()) {
            // There is a conflict, try other alternatives
            has_failed = Some(last_module);
            continue;
          }
          selected_module = last_module;
          has_failed = None;
          continue 'outer;
        }
        break;
      }
      if let Some(has_failed) = has_failed {
        // There is a not resolve-able conflict with the selectedModule
        // TODO(hyf0): we should emit a warning here
        tracing::warn!("Conflicting order between");
        let conflict = CssOrderConflicts {
          chunk: chunk.ukey(),
          failed_module: has_failed.identifier(),
          selected_module: selected_module.identifier(),
        };
        if let Some(conflicts) = &mut conflicts {
          conflicts.push(conflict);
        } else {
          conflicts = Some(vec![conflict])
        }
        // 		if (compilation) {
        // 			// TODO print better warning
        // 			compilation.warnings.push(
        // 				new Error(
        // 					`chunk ${
        // 						chunk.name || chunk.id
        // 					}\nConflicting order between ${hasFailed.readableIdentifier(
        // 						compilation.requestShortener
        // 					)} and ${selectedModule.readableIdentifier(
        // 						compilation.requestShortener
        // 					)}`
        // 				)
        // 			);
        // 		}

        selected_module = has_failed;
      }
      // Insert the selected module into the final modules list
      final_modules.push(selected_module);
      // Remove the selected module from all lists
      for SortedModules { set, list } in &mut modules_by_chunk_group {
        let last_module = list.last();
        if last_module
          .is_some_and(|last_module| last_module.identifier() == selected_module.identifier())
        {
          list.pop();
          set.remove(&selected_module.identifier());
        } else if has_failed.is_some() && set.contains(&selected_module.identifier()) {
          let idx = list
            .iter()
            .position(|m| m.identifier() == selected_module.identifier());
          if let Some(idx) = idx {
            list.remove(idx);
          }
        }
      }

      modules_by_chunk_group.sort_unstable_by(compare_module_lists);
    }
    (final_modules, conflicts)
  }
}

#[derive(Debug)]
struct SortedModules<'module> {
  pub list: Vec<&'module dyn Module>,
  pub set: IdentifierSet,
}

fn compare_module_lists(a: &SortedModules, b: &SortedModules) -> cmp::Ordering {
  let a = &a.list;
  let b = &b.list;
  if a.is_empty() {
    if b.is_empty() {
      cmp::Ordering::Equal
    } else {
      cmp::Ordering::Greater
    }
  } else if b.is_empty() {
    cmp::Ordering::Less
  } else {
    compare_modules_by_identifier(
      &a.last().expect("Must have a module").identifier(),
      &b.last().expect("Must have a module").identifier(),
    )
  }
}
