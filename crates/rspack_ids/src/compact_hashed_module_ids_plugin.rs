use derive_more::Debug;
use rayon::prelude::*;
use rspack_core::{
  ChunkGraph, Compilation, CompilationModuleIds, ModuleGraph, ModuleIdentifier, ModuleIdsArtifact,
  Plugin, incremental::IncrementalPasses,
};
use rspack_error::{Diagnostic, Result, error};
use rspack_hook::{plugin, plugin_hook};
use rspack_util::{
  identifier::{make_paths_relative, push_make_paths_relative},
  sort::SortExt,
};

use crate::{
  compact_hashed_id::{
    FULL_IDENTIFIER_LENGTH, MAX_REHASH_ATTEMPTS, ModuleIdAssigner, hash_identifier,
    normalize_min_length, validate_min_length,
  },
  id_helpers::{PreOrderIndexOrIdKey, collect_used_module_ids_and_modules},
};

#[derive(Debug, Clone, Default)]
pub struct CompactHashedModuleIdsPluginOptions {
  pub min_length: Option<usize>,
  pub salt: Option<u32>,
}

#[plugin]
#[derive(Debug)]
pub struct CompactHashedModuleIdsPlugin {
  min_length: usize,
  salt: u32,
}

impl Default for CompactHashedModuleIdsPlugin {
  fn default() -> Self {
    Self::new(Default::default())
  }
}

impl CompactHashedModuleIdsPlugin {
  pub fn new(options: CompactHashedModuleIdsPluginOptions) -> Self {
    Self::new_inner(
      normalize_min_length(options.min_length),
      options.salt.unwrap_or_default(),
    )
  }
}

#[plugin_hook(CompilationModuleIds for CompactHashedModuleIdsPlugin)]
async fn module_ids(
  &self,
  compilation: &Compilation,
  module_ids: &mut ModuleIdsArtifact,
  preserved_module_ids: &ModuleIdsArtifact,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULE_IDS | IncrementalPasses::MODULES_HASHES,
    "CompactHashedModuleIdsPlugin (optimization.moduleIds = \"compact-hashed\")",
    "it requires calculating the id of all the modules, which is a global effect",
  ) {
    if let Some(diagnostic) = diagnostic {
      diagnostics.push(diagnostic);
    }
    module_ids.retain(|module, _| preserved_module_ids.contains_key(module));
  }

  validate_min_length(
    self.min_length,
    FULL_IDENTIFIER_LENGTH,
    "CompactHashedModuleIdsPlugin",
  )?;

  let (used_ids, modules) = collect_used_module_ids_and_modules(compilation, module_ids);
  let modules = order_modules(compilation.get_module_graph(), modules);

  let mut module_ids_map = std::mem::take(module_ids);
  let context = compilation.options.context.as_ref();

  let hash_name = |name: &str| hash_identifier(name, self.salt);
  // Indexed collection preserves prefix priority. Reuse a path buffer per Rayon job.
  let modules_with_hashes = modules
    .into_par_iter()
    .with_min_len(16)
    .map_init(String::new, |name, id| {
      name.clear();
      push_make_paths_relative(context, &id, name);
      (id, hash_name(name))
    })
    .collect::<Vec<_>>();

  module_ids_map.reserve(modules_with_hashes.len());
  let mut id_assigner = ModuleIdAssigner::new(self.min_length, used_ids, modules_with_hashes.len());
  for (id, hash) in modules_with_hashes {
    let Some(module_id) = id_assigner.try_assign(hash).or_else(|| {
      // Only duplicate full hashes or exhausted prefixes need the name again.
      let name = make_paths_relative(context, &id);
      (1..MAX_REHASH_ATTEMPTS)
        .find_map(|salt| id_assigner.try_assign(hash_name(&format!("{name}\0{salt}"))))
    }) else {
      return Err(error!(
        "Unable to assign a unique compact-hashed id to module '{}' after {MAX_REHASH_ATTEMPTS} rehash attempts",
        id
      ));
    };

    ChunkGraph::set_module_id(&mut module_ids_map, id, module_id);
  }

  *module_ids = module_ids_map;
  Ok(())
}

fn order_modules(
  module_graph: &ModuleGraph,
  mut modules: Vec<ModuleIdentifier>,
) -> Vec<ModuleIdentifier> {
  // A permutation of 0..len needs no comparisons. Leave the original input
  // untouched until we know every candidate has a distinct, in-range index.
  let mut ordered = vec![None; modules.len()];
  let dense = modules.iter().all(|id| {
    let Some(slot) = module_graph
      .get_pre_order_index(id)
      .and_then(|index| ordered.get_mut(index as usize))
    else {
      return false;
    };
    slot.replace(*id).is_none()
  });
  if dense {
    return ordered
      .into_iter()
      .map(|slot| slot.expect("all pre-order slots are filled"))
      .collect();
  }

  // Orphan CSS modules can lack an index. Keep the original index sort
  // for equal keys, including identifiers that differ only in case.
  modules.sort_introsort_by_cached_key(|id| PreOrderIndexOrIdKey::new(module_graph, id));
  modules
}

impl Plugin for CompactHashedModuleIdsPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compilation_hooks.module_ids.tap(module_ids::new(self));
    Ok(())
  }
}
