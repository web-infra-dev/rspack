use derive_more::Debug;
use rayon::prelude::*;
use rspack_core::{
  ChunkGraph, Compilation, CompilationModuleIds, ModuleId, ModuleIdsArtifact, Plugin,
  incremental::IncrementalPasses,
};
use rspack_error::{Diagnostic, Result, error};
use rspack_hook::{plugin, plugin_hook};
use rspack_util::{
  itoa,
  number_hash::{get_number_hash_combined_from_state, get_number_hash_state},
};
use rustc_hash::FxHashSet;

use crate::id_helpers::{
  ModuleFilterFn, assign_deterministic_ids_with_hash, collect_used_module_ids_and_candidates,
  compare_by_pre_order_index_or_id, get_deterministic_id_range,
  get_used_module_ids_and_modules_with_async_filter, push_full_module_name,
};

#[derive(Debug, Clone, Default)]
pub struct DeterministicModuleIdsPluginOptions {
  pub context: Option<String>,
  #[debug(skip)]
  pub test: Option<ModuleFilterFn>,
  pub max_length: Option<usize>,
  pub salt: Option<usize>,
  pub fixed_length: Option<bool>,
  pub fail_on_conflict: Option<bool>,
}

#[plugin]
#[derive(Debug)]
pub struct DeterministicModuleIdsPlugin {
  context: Option<String>,
  #[debug(skip)]
  test: Option<ModuleFilterFn>,
  max_length: usize,
  salt: usize,
  fixed_length: bool,
  fail_on_conflict: bool,
}

impl Default for DeterministicModuleIdsPlugin {
  fn default() -> Self {
    Self::new(Default::default())
  }
}

impl DeterministicModuleIdsPlugin {
  pub fn new(options: DeterministicModuleIdsPluginOptions) -> Self {
    Self::new_inner(
      options.context,
      options.test,
      options
        .max_length
        .filter(|max_length| *max_length != 0)
        .unwrap_or(3),
      options.salt.unwrap_or_default(),
      options.fixed_length.unwrap_or_default(),
      options.fail_on_conflict.unwrap_or_default(),
    )
  }
}

#[plugin_hook(CompilationModuleIds for DeterministicModuleIdsPlugin)]
async fn module_ids(
  &self,
  compilation: &Compilation,
  module_ids: &mut ModuleIdsArtifact,
  preserved_module_ids: &ModuleIdsArtifact,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULE_IDS | IncrementalPasses::MODULES_HASHES,
    "DeterministicModuleIdsPlugin (optimization.moduleIds = \"deterministic\")",
    "it requires calculating the id of all the modules, which is a global effect",
  ) {
    if let Some(diagnostic) = diagnostic {
      diagnostics.push(diagnostic);
    }
    module_ids.retain(|module, _| preserved_module_ids.contains_key(module));
  }

  // Use the sync path when no async test filter is provided (the common case),
  // avoiding unnecessary async overhead on the hot path.
  let module_graph = compilation.get_module_graph();
  let (used_ids, modules) = if self.test.is_some() {
    let (used_ids, modules) = get_used_module_ids_and_modules_with_async_filter(
      compilation,
      module_ids,
      self.test.as_ref(),
    )
    .await?;
    let modules = modules
      .into_iter()
      .filter_map(|identifier| {
        module_graph
          .module_by_identifier(&identifier)
          .map(|module| {
            (
              identifier,
              module,
              module_graph.get_pre_order_index(&identifier),
            )
          })
      })
      .collect();
    (used_ids, modules)
  } else {
    collect_used_module_ids_and_candidates(compilation, module_ids, |identifier, module| {
      (
        identifier,
        module,
        module_graph.get_pre_order_index(&identifier),
      )
    })
  };

  let mut module_ids_map = std::mem::take(module_ids);
  let context = self
    .context
    .as_deref()
    .unwrap_or(compilation.options.context.as_ref());
  let mut conflicts = 0;

  let used_ids_len = used_ids.len();
  let ranges = [10usize
    .checked_pow(self.max_length as u32)
    .unwrap_or(usize::MAX)];
  let expand_factor = if self.fixed_length { 0 } else { 10 };
  let range = get_deterministic_id_range(modules.len(), &ranges, expand_factor, used_ids_len);

  let modules_with_hashes = modules
    .into_par_iter()
    // Keep enough modules in each Rayon job to amortize growing its path buffer.
    .with_min_len(16)
    .map_init(
      String::new,
      |full_name, (identifier, module, pre_order_index)| {
        full_name.clear();
        push_full_module_name(module, context, full_name);
        (
          identifier,
          pre_order_index,
          get_number_hash_state(full_name, range),
        )
      },
    )
    .collect::<Vec<_>>();

  let mut used_module_ids = FxHashSet::with_capacity_and_hasher(
    used_ids_len + modules_with_hashes.len(),
    Default::default(),
  );
  used_module_ids.extend(used_ids.into_iter().map(ModuleId::from));
  module_ids_map.reserve(modules_with_hashes.len());

  let mut id_buffer = itoa::Buffer::new();
  assign_deterministic_ids_with_hash(
    modules_with_hashes,
    |(a_identifier, a_pre_order_index, _), (b_identifier, b_pre_order_index, _)| {
      compare_by_pre_order_index_or_id(
        *a_pre_order_index,
        a_identifier,
        *b_pre_order_index,
        b_identifier,
      )
    },
    |(module_identifier, _, _), id| {
      let module_id = ModuleId::from(id_buffer.format(id));
      if !used_module_ids.insert(module_id.clone()) {
        conflicts += 1;
        return false;
      }
      ChunkGraph::set_module_id(&mut module_ids_map, *module_identifier, module_id);
      true
    },
    |(_, _, hash_state), suffix| get_number_hash_combined_from_state(*hash_state, suffix),
    self.salt,
  );
  *module_ids = module_ids_map;
  if self.fail_on_conflict && conflicts > 0 {
    return Err(error!(
      "Assigning deterministic module ids has lead to {conflicts} conflict{}.\nIncrease the 'maxLength' to increase the id space and make conflicts less likely (recommended when there are many conflicts or application is expected to grow), or add an 'salt' number to try another hash starting value in the same id space (recommended when there is only a single conflict).",
      if conflicts > 1 { "s" } else { "" }
    ));
  }
  Ok(())
}

impl Plugin for DeterministicModuleIdsPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compilation_hooks.module_ids.tap(module_ids::new(self));
    Ok(())
  }
}
