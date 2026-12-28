use std::sync::Arc;

use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  BuildModuleGraphArtifact, ChunkUkey, CommonJsExternalRequireKind, Compilation,
  ConcatenatedModule, DependenciesBlock, Dependency, DependencyId, DependencyTemplate,
  ExportsInfoArtifact, ExternalModule, ImportPhase, InitFragmentExt, InitFragmentKey,
  InitFragmentStage, ModuleGraph, ModuleIdentifier, NormalInitFragment, RuntimeSpec,
};
use rspack_plugin_javascript::dependency::{
  ESMExportImportedSpecifierDependency, ESMImportSideEffectDependency,
  ESMImportSpecifierDependency, ImportDependency,
};
use rspack_util::fx_hash::FxIndexSet;
use rustc_hash::FxHashSet;

fn is_star_reexport_needed_by_consumers(
  module_id: &ModuleIdentifier,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  let exports_info = exports_info_artifact.get_exports_info_data(module_id);
  mg.get_incoming_connections(module_id).any(|conn| {
    // Entry dependencies have no originating module.
    if conn.original_module_identifier.is_none() {
      return false;
    }
    let dep = mg.dependency_by_id(&conn.dependency_id);
    if dep.as_any().is::<ESMImportSideEffectDependency>() {
      return false;
    }
    if let Some(import_dep) = dep.as_any().downcast_ref::<ESMImportSpecifierDependency>() {
      let ids = import_dep.get_ids(mg);
      return ids.first().is_none_or(|id| {
        !matches!(
          exports_info.get_read_only_export_info(id).provided(),
          Some(rspack_core::ExportProvided::Provided)
        )
      });
    }
    if let Some(export_dep) = dep
      .as_any()
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
    {
      if export_dep.name.is_none() {
        return true;
      }
      let ids = export_dep.get_ids(mg);
      return ids.first().is_none_or(|id| {
        !matches!(
          exports_info.get_read_only_export_info(id).provided(),
          Some(rspack_core::ExportProvided::Provided)
        )
      });
    }
    // Dynamic imports, CommonJS requires, etc. may access star-re-exported properties.
    true
  })
}

pub fn cutout_star_re_export_externals(
  compilation: &Compilation,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
) {
  let mg = build_module_graph_artifact.get_module_graph();
  let mut connections_to_disable = FxHashSet::default();
  let mut cutout_entry_modules = IdentifierSet::default();

  let entry_modules = build_module_graph_artifact
    .entry_dependencies
    .iter()
    .filter_map(|dep_id| mg.module_identifier_by_dependency_id(dep_id))
    .copied()
    .collect::<IdentifierSet>();

  for module_id in &entry_modules {
    if is_star_reexport_needed_by_consumers(module_id, mg, exports_info_artifact) {
      continue;
    }
    let module = mg
      .module_by_identifier(module_id)
      .expect("should have entry module");
    let mut side_effects_deps_by_module = IdentifierMap::<Vec<DependencyId>>::default();
    let mut star_export_deps_by_module = IdentifierMap::default();

    for dep in module.get_dependencies() {
      let dep_id = dep.id();
      let Some(module) = mg.get_module_by_dependency_id(dep_id) else {
        continue;
      };

      let Some(external_module) = module.downcast_ref::<ExternalModule>() else {
        continue;
      };
      if external_module.resolve_external_type() != "module" {
        continue;
      }

      if dep.as_any().is::<ESMImportSideEffectDependency>() {
        side_effects_deps_by_module
          .entry(external_module.id)
          .or_default()
          .push(*dep_id);
      } else if let Some(esm_export_dep) = dep
        .as_any()
        .downcast_ref::<ESMExportImportedSpecifierDependency>()
        && esm_export_dep.star_export_index.is_some()
      {
        *star_export_deps_by_module
          .entry(external_module.id)
          .or_insert(0) += 1;

        connections_to_disable.insert(*dep_id);
        cutout_entry_modules.insert(*module_id);
      }
    }

    for (module_id, side_effect_deps) in side_effects_deps_by_module {
      let star_count = star_export_deps_by_module.get(&module_id).unwrap_or(&0);
      if side_effect_deps.len() == *star_count {
        connections_to_disable.extend(side_effect_deps);
      }
    }
  }

  let mg = build_module_graph_artifact.get_module_graph_mut();
  for dep_id in &connections_to_disable {
    let conn = mg
      .connection_by_dependency_id_mut(dep_id)
      .expect("definitely has connection");
    conn.force_inactive();
  }

  // correct exports info
  for module_id in cutout_entry_modules {
    let module = mg
      .module_by_identifier(&module_id)
      .expect("should have entry module");

    if !module.build_meta().esm() {
      continue;
    }

    let exports_info = exports_info_artifact.get_exports_info_data(&module_id);

    // re check
    if matches!(
      exports_info.other_exports_info().provided(),
      Some(rspack_core::ExportProvided::Unknown)
    ) {
      let has_unknown_exports = module.get_dependencies().iter().any(|dep| {
        if connections_to_disable.contains(dep.id()) {
          return false;
        }

        let Some(exports) = dep.get_exports(
          mg,
          &compilation.module_graph_cache_artifact,
          exports_info_artifact,
        ) else {
          return false;
        };

        match &exports.exports {
          rspack_core::ExportsOfExportsSpec::UnknownExports => true,
          rspack_core::ExportsOfExportsSpec::NoExports => false,
          rspack_core::ExportsOfExportsSpec::Names(_) => false,
          rspack_core::ExportsOfExportsSpec::Single { .. } => false,
        }
      });

      if !has_unknown_exports {
        let exports_info = exports_info_artifact.get_exports_info_data_mut(&module_id);
        exports_info
          .other_exports_info_mut()
          .set_provided(Some(rspack_core::ExportProvided::NotProvided));
      }
    }
  }
}

pub fn cutout_dyn_import_externals(
  cutout_all_externals: bool,
  output_module: bool,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
) {
  let mg = build_module_graph_artifact.get_module_graph();
  let mut connections_to_disable = Vec::new();
  for (_, module) in mg.modules() {
    let mut blocks = module.get_blocks().iter().collect::<Vec<_>>();
    while let Some(block) = blocks.pop() {
      blocks.extend(block.get_blocks());
      for block_dep in block.get_dependencies() {
        let block_dep_id = block_dep.id();
        if !block_dep.as_any().is::<ImportDependency>() {
          continue;
        }
        let Some(external) = mg
          .get_module_by_dependency_id(block_dep_id)
          .and_then(|module| module.downcast_ref::<ExternalModule>())
        else {
          continue;
        };
        if output_module && !cutout_all_externals {
          let ty = external.resolve_external_type();
          if !matches!(ty, "import" | "module")
            && CommonJsExternalRequireKind::from_external_type(ty).is_none()
          {
            continue;
          }
        }
        connections_to_disable.push(*block_dep_id);
      }
    }
  }

  let mg = build_module_graph_artifact.get_module_graph_mut();
  for dep_id in connections_to_disable {
    let conn = mg
      .connection_by_dependency_id_mut(&dep_id)
      .expect("definitely has connection");
    conn.force_inactive();
  }
}

pub fn render_dyn_import_external_module(
  import_dep: &ImportDependency,
  external_module: &ExternalModule,
  source: &mut rspack_core::TemplateReplaceSource,
) {
  let request = external_module.get_request();
  let attributes_str = if let Some(attributes) = import_dep.get_attributes() {
    format!(
      ", {{ with: {} }}",
      simd_json::to_string(attributes).expect("invalid json to_string")
    )
  } else {
    String::new()
  };
  let comments_str = {
    let mut comments_string = String::new();

    for (line_comment, comment) in import_dep.comments.iter() {
      if *line_comment {
        comments_string.push_str(&format!("//{comment}\n"));
      } else {
        comments_string.push_str(&format!("/*{comment}*/ "));
      }
    }

    comments_string
  };

  let callee = match import_dep.get_phase() {
    ImportPhase::Evaluation => "import",
    ImportPhase::Source => "import.source",
    ImportPhase::Defer => "import.defer",
  };

  source.replace(
    import_dep.range.start,
    import_dep.range.end,
    format!(
      "{callee}({}{}{})",
      comments_str,
      rspack_util::json_stringify_str(&request.primary),
      attributes_str
    ),
    None,
  );
}

#[derive(Debug)]
pub(crate) struct ImportDependencyTemplate {
  pub(crate) template: Option<Arc<dyn DependencyTemplate>>,
}

impl DependencyTemplate for ImportDependencyTemplate {
  fn render(
    &self,
    dep: &dyn rspack_core::DependencyCodeGeneration,
    source: &mut rspack_core::rspack_sources::ReplaceSource,
    code_generatable_context: &mut rspack_core::TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ImportDependency>()
      .expect("should be import dependency");
    let mg = code_generatable_context.compilation.get_module_graph();
    let ref_module = mg.get_module_by_dependency_id(&dep.id);
    if let Some(external) = ref_module.and_then(|m| m.downcast_ref::<ExternalModule>()) {
      render_dyn_import_external_module(dep, external, source);
      return;
    }

    if let Some(template) = &self.template {
      template.render(dep, source, code_generatable_context);
    }
  }
}

#[derive(Debug)]
pub(crate) struct ExportImportedDependencyTemplate {
  pub(crate) template: Option<Arc<dyn DependencyTemplate>>,
}

impl DependencyTemplate for ExportImportedDependencyTemplate {
  fn render(
    &self,
    dep: &dyn rspack_core::DependencyCodeGeneration,
    source: &mut rspack_core::rspack_sources::ReplaceSource,
    code_generatable_context: &mut rspack_core::TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
      .expect("should be export imported dependency");
    let mg = code_generatable_context.compilation.get_module_graph();

    if dep.star_export_index.is_some()
      && let Some(conn) = mg.connection_by_dependency_id(&dep.id)
      // Only emit the preserved star re-export when `cutout_star_re_export_externals`
      // actually disabled this connection.
      && !conn.conditional
      && !conn.is_active(
        mg,
        code_generatable_context.runtime,
        &code_generatable_context
          .compilation
          .module_graph_cache_artifact,
        &code_generatable_context
          .compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        &code_generatable_context.compilation.exports_info_artifact,
      )
      && let Some(module) = mg
        .module_by_identifier(conn.module_identifier())
        .and_then(|m| {
          m.downcast_ref::<ExternalModule>()
            .filter(|&m| m.resolve_external_type() == "module")
        })
      // TODO: should cache calculate results for this
      && code_generatable_context
        .compilation
        .entry_modules()
        .contains(&code_generatable_context.module.identifier())
    {
      let request = module.get_request();
      let chunk_init_fragments = code_generatable_context.chunk_init_fragments();
      chunk_init_fragments.push(
        NormalInitFragment::new(
          format!(
            "export * from {};\n",
            rspack_util::json_stringify_str(request.primary())
          ),
          InitFragmentStage::StageESMImports,
          0,
          InitFragmentKey::Const(format!("esm_module_reexport_star_{}", dep.request)),
          None,
        )
        .boxed(),
      );
      return;
    }

    if let Some(template) = &self.template {
      template.render(dep, source, code_generatable_context);
    }
  }
}

fn visit_active_external_star_reexports(
  module_id: ModuleIdentifier,
  compilation: &Compilation,
  runtime: Option<&RuntimeSpec>,
  visited: &mut IdentifierSet,
  active_sources: &mut FxIndexSet<String>,
  cutout_sources: &mut FxHashSet<String>,
) {
  if !visited.insert(module_id) {
    return;
  }
  let module_graph = compilation.get_module_graph();
  let Some(module) = module_graph.module_by_identifier(&module_id) else {
    return;
  };
  let target_module =
    if let Some(concat_module) = module.as_any().downcast_ref::<ConcatenatedModule>() {
      let root_id = concat_module.get_root();
      if !visited.insert(root_id) {
        return;
      }
      let Some(root) = module_graph.module_by_identifier(&root_id) else {
        return;
      };
      root
    } else {
      module
    };
  let is_entry = compilation
    .entry_modules()
    .contains(&target_module.identifier());

  for dep in target_module.get_dependencies() {
    let Some(export_dep) = dep
      .as_any()
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
    else {
      continue;
    };
    if export_dep.star_export_index.is_none() {
      continue;
    }
    let Some(conn) = module_graph.connection_by_dependency_id(dep.id()) else {
      continue;
    };
    let is_active = conn.is_active(
      module_graph,
      runtime,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &compilation.exports_info_artifact,
    );
    // `cutout_star_re_export_externals` calls `force_inactive()` (setting `conditional = false`).
    // When it leaves the edge intact (e.g. another entry imports `* as ns`), `library.type: "module"`
    // still marks `other_exports_info` unused in this entry's runtime, so `is_active` can be false
    // while `conn.conditional` remains true.
    let not_cutout = conn.conditional || is_active;
    let ref_id = *conn.module_identifier();
    if let Some(external) = module_graph
      .module_by_identifier(&ref_id)
      .and_then(|m| m.downcast_ref::<ExternalModule>())
    {
      if external.resolve_external_type() != "module" {
        continue;
      }
      let request = external.get_request().primary().to_string();
      if not_cutout {
        active_sources.insert(request);
      } else if is_entry {
        // Already emitted by `ExportImportedDependencyTemplate`.
        cutout_sources.insert(request);
      }
    } else if not_cutout {
      visit_active_external_star_reexports(
        ref_id,
        compilation,
        runtime,
        visited,
        active_sources,
        cutout_sources,
      );
    }
  }
}

pub(crate) fn collect_active_external_star_reexports(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  entry_modules: &[ModuleIdentifier],
) -> Vec<String> {
  if !compilation.options.output.module {
    return Vec::new();
  }
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  let runtime = Some(chunk.runtime());
  let mut visited = IdentifierSet::default();
  let mut active_sources = FxIndexSet::default();
  let mut cutout_sources = FxHashSet::default();

  for &entry_module_id in entry_modules {
    visit_active_external_star_reexports(
      entry_module_id,
      compilation,
      runtime,
      &mut visited,
      &mut active_sources,
      &mut cutout_sources,
    );
  }

  active_sources
    .into_iter()
    .filter(|source| !cutout_sources.contains(source))
    .collect()
}
