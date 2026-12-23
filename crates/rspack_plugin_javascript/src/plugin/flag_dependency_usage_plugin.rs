use std::{
  collections::{VecDeque, hash_map::Entry},
  sync::Arc,
};

use rayon::prelude::*;
use rspack_collections::IdentifierMap;
use rspack_core::{
  AsyncDependenciesBlockId, BuildMetaExportsType, CanInlineUse, Compilation,
  CompilationOptimizeDependencies, ConnectionState, ContextTypePrefix, DependenciesBlock,
  Dependency, DependencyId, DependencyType, ExportsInfo, ExportsInfoArtifact, ExportsInfoData,
  GroupOptions, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier, Plugin, ReferencedExport,
  ReferencedExportFlags, ReferencedExportPath, RuntimeSpec, SideEffectsOptimizeArtifact,
  SideEffectsStateArtifact, UsageState, build_module_graph::BuildModuleGraphArtifact,
  get_entry_runtime, incremental::IncrementalPasses, is_exports_object_referenced,
  is_no_exports_referenced, module_declared_side_effect_free,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_util::queue::Queue;
use rustc_hash::FxHashMap as HashMap;

use crate::dependency::import_specifier_conditions;

type SharedRuntimeSpec = Option<Arc<RuntimeSpec>>;
type ProcessBlockTask = (ModuleOrAsyncDependenciesBlock, SharedRuntimeSpec, bool);
type NonNestedTask = (SharedRuntimeSpec, bool, Vec<ReferencedExport>);
type NestedTask = (
  SharedRuntimeSpec,
  bool,
  ModuleIdentifier,
  ExportsInfo,
  Vec<ReferencedExport>,
);

struct ModuleTasks {
  blocks: Vec<ProcessBlockTask>,
  nested: Vec<NestedTask>,
  non_nested: Vec<(ModuleIdentifier, NonNestedTask)>,
}

#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
enum ModuleOrAsyncDependenciesBlock {
  Module(ModuleIdentifier),
  AsyncDependenciesBlock(AsyncDependenciesBlockId),
}

#[derive(Debug, Clone)]
enum ProcessModuleReferencedExports {
  Map(HashMap<ReferencedExportPath, ReferencedExportFlags>),
  ExtendRef(Vec<ReferencedExport>),
}

pub struct FlagDependencyUsagePluginProxy<'a> {
  global: bool,
  compilation: &'a Compilation,
  build_module_graph_artifact: &'a BuildModuleGraphArtifact,
  exports_info_artifact: &'a mut ExportsInfoArtifact,
  exports_info_module_map: Option<HashMap<ExportsInfo, ModuleIdentifier>>,
}

impl<'a> FlagDependencyUsagePluginProxy<'a> {
  pub fn new(
    global: bool,
    compilation: &'a Compilation,
    build_module_graph_artifact: &'a BuildModuleGraphArtifact,
    exports_info_artifact: &'a mut ExportsInfoArtifact,
  ) -> Self {
    Self {
      global,
      compilation,
      build_module_graph_artifact,
      exports_info_artifact,
      exports_info_module_map: None,
    }
  }

  fn apply(&mut self) {
    let module_graph = self.build_module_graph_artifact.get_module_graph();
    self.exports_info_artifact.reset_all_exports_info_used();
    let mut q = Queue::new();

    let mut global_runtime: Option<RuntimeSpec> = if self.global {
      None
    } else {
      let mut global_runtime = RuntimeSpec::default();
      for block in module_graph.blocks().values() {
        if let Some(GroupOptions::Entrypoint(options)) = block.get_group_options()
          && let Some(runtime) = RuntimeSpec::from_entry_options(options)
        {
          global_runtime.extend(&runtime);
        }
      }
      Some(global_runtime)
    };
    let entries = &self.compilation.entries;
    for (entry_name, entry) in entries.iter() {
      let runtime = if self.global {
        None
      } else {
        Some(Arc::new(get_entry_runtime(
          entry_name,
          &entry.options,
          entries,
        )))
      };
      if let Some(runtime) = runtime.as_deref() {
        global_runtime.get_or_insert_default().extend(runtime);
      }
      for &dep in entry.dependencies.iter() {
        self.process_entry_dependency(dep, runtime.clone(), &mut q);
      }
      for &dep in entry.include_dependencies.iter() {
        self.process_entry_dependency(dep, runtime.clone(), &mut q);
      }
    }
    let global_runtime = global_runtime.map(Arc::new);
    for &dep in &self.compilation.global_entry.dependencies {
      self.process_entry_dependency(dep, global_runtime.clone(), &mut q);
    }
    for &dep in &self.compilation.global_entry.include_dependencies {
      self.process_entry_dependency(dep, global_runtime.clone(), &mut q);
    }

    loop {
      let batch = q.drain().collect::<Vec<_>>();

      self.compilation.module_graph_cache_artifact.freeze();

      // Collect and partition referenced exports in one read-only parallel pass.
      let collected = batch
        .into_par_iter()
        .map_init(
          Vec::new,
          |dependencies, (block_id, runtime, force_side_effects)| {
            self.collect_module_tasks(
              module_graph,
              block_id,
              &runtime,
              force_side_effects,
              dependencies,
            )
          },
        )
        .collect::<Vec<_>>();

      let mut nested_tasks = vec![];
      // Keep the full batch size, including leaves. Changing the capacity can
      // change target iteration order when entry runtimes overlap.
      let mut non_nested_tasks: IdentifierMap<Vec<NonNestedTask>> =
        IdentifierMap::with_capacity_and_hasher(collected.len(), Default::default());
      for ModuleTasks {
        blocks,
        nested,
        non_nested,
      } in collected
      {
        for block in blocks {
          q.enqueue(block);
        }
        for (module_id, task) in non_nested {
          non_nested_tasks.entry(module_id).or_default().push(task);
        }
        nested_tasks.extend(nested);
      }

      // We can ensure that only the module's exports info data will be modified,
      // so we can process these non-nested tasks parallelly by moving the exports info data out
      // and setting it back after processing. This avoids cloning large exports info maps while
      // preserving the original rayon work shape.
      let non_nested_res = {
        let non_nested_tasks = non_nested_tasks
          .into_iter()
          .map(|(module_id, tasks)| {
            let exports_info_id = self.exports_info_artifact.get_exports_info(&module_id);

            // Move the data out at the call site instead of adding an artifact helper.
            // Here each `module_id` owns a distinct exports info id, so two module
            // ids won't take the same exports info data. The temporary default value is
            // not read before the processed data is set back below.
            let exports_info = std::mem::take(
              self
                .exports_info_artifact
                .get_exports_info_mut_by_id(&exports_info_id),
            );
            (module_id, (tasks, exports_info))
          })
          .collect::<Vec<_>>();
        non_nested_tasks
          .into_par_iter()
          .map(|(module_id, (tasks, mut exports_info))| {
            let module = module_graph
              .module_by_identifier(&module_id)
              .expect("should have module");
            let is_exports_type_unset = matches!(
              module.build_meta().exports_type(),
              BuildMetaExportsType::Unset
            );
            let is_side_effect_free =
              module_declared_side_effect_free(module.as_ref()).unwrap_or_default();

            let res = tasks
              .into_iter()
              .filter_map(|task| {
                process_referenced_module_without_nested(
                  module_id,
                  is_exports_type_unset,
                  is_side_effect_free,
                  &mut exports_info,
                  task,
                )
              })
              .collect::<Vec<_>>();
            (exports_info, res)
          })
          .collect::<Vec<_>>()
      };

      for (exports_info, res) in non_nested_res {
        for task in res {
          q.enqueue(task);
        }
        self
          .exports_info_artifact
          .set_exports_info_by_id(exports_info.id(), exports_info);
      }

      // for nested tasks, just process them one by one to prevent conflicts while modifying the exports info data
      for (runtime, force_side_effects, module_id, exports_info, referenced_exports) in nested_tasks
      {
        self.process_referenced_module(
          exports_info,
          module_id,
          referenced_exports,
          runtime,
          force_side_effects,
          &mut q,
        );
      }

      self.compilation.module_graph_cache_artifact.unfreeze();

      if q.is_empty() {
        break;
      }
    }
  }

  fn collect_module_tasks(
    &self,
    module_graph: &ModuleGraph,
    block_id: ModuleOrAsyncDependenciesBlock,
    runtime: &SharedRuntimeSpec,
    force_side_effects: bool,
    dependencies: &mut Vec<(DependencyId, ModuleIdentifier)>,
  ) -> ModuleTasks {
    let compilation = self.compilation;

    let blocks = collect_active_dependencies(
      block_id,
      runtime,
      module_graph,
      &compilation.module_graph_cache_artifact,
      &self.build_module_graph_artifact.side_effects_state_artifact,
      self.exports_info_artifact,
      self.global,
      dependencies,
    );
    let mut map = IdentifierMap::with_capacity_and_hasher(dependencies.len(), Default::default());

    for &(dep_id, module_id) in dependencies.iter() {
      let dep = module_graph.dependency_by_id(&dep_id);
      let referenced_exports_result = get_dependency_referenced_exports(
        dep,
        module_graph,
        &compilation.module_graph_cache_artifact,
        self.exports_info_artifact,
        runtime.as_deref(),
      );

      if !compilation
        .plugin_driver
        .compilation_hooks
        .dependency_referenced_exports
        .is_empty()
      {
        let _ = compilation
          .plugin_driver
          .compilation_hooks
          .dependency_referenced_exports
          .call(
            compilation,
            &dep_id,
            &referenced_exports_result,
            runtime.as_deref(),
            Some(module_graph),
          );
      }

      if let Some(referenced_exports) = referenced_exports_result {
        // An active import() must evaluate its target even when no exports are
        // read and package metadata declares the target side-effect-free.
        let force_evaluation = matches!(
          dep.dependency_type(),
          DependencyType::DynamicImport
            | DependencyType::DynamicImportEager
            | DependencyType::DynamicImportWeak
            | DependencyType::ContextElement(ContextTypePrefix::Import)
        );
        match map.entry(module_id) {
          Entry::Occupied(mut occ) => {
            let (old_exports, force_side_effects) = occ.get_mut();
            *force_side_effects |= force_evaluation;
            let merged_referenced_exports = merge_referenced_exports(
              Some(std::mem::replace(
                old_exports,
                ProcessModuleReferencedExports::ExtendRef(Vec::new()),
              )),
              referenced_exports,
            );
            if let Some(new_referenced_exports) = merged_referenced_exports {
              occ.get_mut().0 = new_referenced_exports;
            } else {
              occ.remove();
            }
          }
          Entry::Vacant(vac) => {
            if let Some(new_referenced_exports) = merge_referenced_exports(None, referenced_exports)
            {
              vac.insert((new_referenced_exports, force_evaluation));
            }
          }
        }
      }
    }

    let mut nested = Vec::new();
    let mut non_nested = Vec::with_capacity(map.len());
    for (module_id, (referenced_exports, force_evaluation)) in map {
      let force_side_effects = force_side_effects || force_evaluation;
      let exports = match referenced_exports {
        ProcessModuleReferencedExports::Map(map) => map
          .into_iter()
          .map(|(name, flags)| ReferencedExport { name, flags })
          .collect(),
        ProcessModuleReferencedExports::ExtendRef(extend_ref) => extend_ref,
      };
      if exports.iter().any(|export| export.name.len() > 1) {
        nested.push((
          runtime.clone(),
          force_side_effects,
          module_id,
          self.exports_info_artifact.get_exports_info(&module_id),
          exports,
        ));
      } else {
        non_nested.push((module_id, (runtime.clone(), force_side_effects, exports)));
      }
    }
    ModuleTasks {
      blocks,
      nested,
      non_nested,
    }
  }

  fn process_entry_dependency(
    &mut self,
    dep: DependencyId,
    runtime: SharedRuntimeSpec,
    queue: &mut Queue<ProcessBlockTask>,
  ) {
    if let Some(module) = self
      .build_module_graph_artifact
      .get_module_graph()
      .module_graph_module_by_dependency_id(&dep)
    {
      let exports_info = self
        .exports_info_artifact
        .get_exports_info(&module.module_identifier);
      self.process_referenced_module(
        exports_info,
        module.module_identifier,
        vec![],
        runtime,
        true,
        queue,
      );
    }
  }

  // Only a change below the root of a nested path needs this index. The
  // module-to-exports mapping is immutable throughout usage propagation.
  fn module_for_exports_info(&mut self, info: ExportsInfo) -> Option<ModuleIdentifier> {
    self
      .exports_info_module_map
      .get_or_insert_with(|| {
        let graph = self.build_module_graph_artifact.get_module_graph();
        let mut owners = HashMap::with_capacity_and_hasher(graph.modules_len(), Default::default());
        for (_, module) in graph.module_graph_modules() {
          let id = module.module_identifier;
          owners.insert(self.exports_info_artifact.get_exports_info(&id), id);
        }
        owners
      })
      .get(&info)
      .copied()
  }

  fn process_referenced_module(
    &mut self,
    mgm_exports_info: ExportsInfo,
    module_id: ModuleIdentifier,
    used_exports: Vec<ReferencedExport>,
    runtime: SharedRuntimeSpec,
    force_side_effects: bool,
    queue: &mut Queue<ProcessBlockTask>,
  ) {
    let module_graph = self.build_module_graph_artifact.get_module_graph();
    let module = module_graph
      .module_by_identifier(&module_id)
      .expect("should have module");
    if !used_exports.is_empty() {
      let need_insert = matches!(
        module.build_meta().exports_type(),
        BuildMetaExportsType::Unset
      );

      if need_insert {
        let flag = mgm_exports_info
          .as_data_mut(self.exports_info_artifact)
          .set_used_without_info(runtime.as_deref());
        if flag {
          queue.enqueue((
            ModuleOrAsyncDependenciesBlock::Module(module_id),
            None,
            false,
          ));
        }
        return;
      }

      for used_export_info in used_exports {
        let can_mangle = used_export_info.can_mangle();
        let can_inline = used_export_info.can_inline();
        let ns_access = used_export_info.ns_access();
        let used_exports = used_export_info.name;
        if used_exports.is_empty() {
          let flag = mgm_exports_info
            .as_data_mut(self.exports_info_artifact)
            .set_used_in_unknown_way(runtime.as_deref());

          if flag {
            queue.enqueue((
              ModuleOrAsyncDependenciesBlock::Module(module_id),
              runtime.clone(),
              false,
            ));
          }
        } else {
          let mut current_exports_info = mgm_exports_info;
          let len = used_exports.len();

          let mut i = 0;
          while i < len {
            let export_info = current_exports_info
              .as_data_mut(self.exports_info_artifact)
              .ensure_export_info(&used_exports[i])
              .as_data_mut(self.exports_info_artifact);
            if ns_access {
              export_info.set_ns_access(true);
            }
            if !can_mangle {
              export_info.set_can_mangle_use(Some(false));
            }
            if export_info.can_inline_use() == Some(CanInlineUse::HasInfo) {
              export_info.set_can_inline_use(Some(if can_inline {
                CanInlineUse::Yes
              } else {
                CanInlineUse::No
              }));
            } else if !can_inline {
              export_info.set_can_inline_use(Some(CanInlineUse::No));
            }

            // `next == len` means the access ends at this export.
            // - for a fake namespace object `ns`,
            // the `default` after it is the exports object itself, so it is skipped:
            //   [ns, data]       -> next = 1, continue with `data`
            //   [ns, default, x] -> next = 2, continue with `x`
            //   [ns, default]    -> next = 2 == len, `ns` is used as a whole
            // - for any other export `next` is `i + 1`.
            let next = len - export_info.strip_self_default(&used_exports[i + 1..]).len();
            if next < len
              && let Some(nested_info) = export_info.exports_info()
            {
              let changed_flag = export_info.set_used_conditionally(
                |used| used == &UsageState::Unused,
                UsageState::OnlyPropertiesUsed,
                runtime.as_deref(),
              );
              if changed_flag {
                let current_module = if current_exports_info == mgm_exports_info {
                  Some(module_id)
                } else {
                  self.module_for_exports_info(current_exports_info)
                };
                if let Some(current_module) = current_module {
                  queue.enqueue((
                    ModuleOrAsyncDependenciesBlock::Module(current_module),
                    runtime.clone(),
                    false,
                  ));
                }
              }
              current_exports_info = nested_info;
              i = next;
              continue;
            }

            let changed_flag = export_info.set_used_conditionally(
              |v| v != &UsageState::Used,
              UsageState::Used,
              runtime.as_deref(),
            );
            if changed_flag {
              let current_module = if current_exports_info == mgm_exports_info {
                Some(module_id)
              } else {
                self.module_for_exports_info(current_exports_info)
              };
              if let Some(current_module) = current_module {
                queue.enqueue((
                  ModuleOrAsyncDependenciesBlock::Module(current_module),
                  runtime.clone(),
                  false,
                ));
              }
            }
            break;
          }
        }
      }
    } else {
      if !force_side_effects
        && module_declared_side_effect_free(module.as_ref()).unwrap_or_default()
      {
        return;
      }
      let changed_flag = mgm_exports_info
        .as_data_mut(self.exports_info_artifact)
        .set_used_for_side_effects_only(runtime.as_deref());
      if changed_flag {
        queue.enqueue((
          ModuleOrAsyncDependenciesBlock::Module(module_id),
          runtime,
          false,
        ));
      }
    }
  }
}

#[plugin]
#[derive(Debug)]
pub struct FlagDependencyUsagePlugin {
  global: bool,
}

impl FlagDependencyUsagePlugin {
  pub fn new(global: bool) -> Self {
    Self::new_inner(global)
  }
}

#[plugin_hook(CompilationOptimizeDependencies for FlagDependencyUsagePlugin)]
async fn optimize_dependencies(
  &self,
  compilation: &Compilation,
  _side_effect_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES,
    "FlagDependencyUsagePlugin (optimization.usedExports = true)",
    "it requires calculating the used exports based on all modules, which is a global effect",
  ) {
    diagnostics.extend(diagnostic);
  }

  let mut proxy = FlagDependencyUsagePluginProxy::new(
    self.global,
    compilation,
    build_module_graph_artifact,
    exports_info_artifact,
  );
  proxy.apply();
  Ok(None)
}

impl Plugin for FlagDependencyUsagePlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));
    Ok(())
  }
}

fn merge_referenced_exports(
  old_referenced_exports: Option<ProcessModuleReferencedExports>,
  referenced_exports: Vec<ReferencedExport>,
) -> Option<ProcessModuleReferencedExports> {
  if old_referenced_exports.is_none()
    || matches!(old_referenced_exports, Some(ProcessModuleReferencedExports::ExtendRef(ref v)) if is_no_exports_referenced(v))
    || is_exports_object_referenced(&referenced_exports)
  {
    return Some(ProcessModuleReferencedExports::ExtendRef(
      referenced_exports,
    ));
  } else if let Some(old_referenced_exports) = old_referenced_exports {
    if is_no_exports_referenced(&referenced_exports) {
      return Some(old_referenced_exports);
    }

    let mut exports_map = match old_referenced_exports {
      ProcessModuleReferencedExports::Map(map) => map,
      ProcessModuleReferencedExports::ExtendRef(ref_items) => ref_items
        .into_iter()
        .map(|item| (item.name, item.flags))
        .collect::<HashMap<_, _>>(),
    };

    for item in referenced_exports {
      match exports_map.entry(item.name) {
        Entry::Occupied(mut occ) => occ.get_mut().merge(item.flags),
        Entry::Vacant(vac) => {
          vac.insert(item.flags);
        }
      }
    }
    return Some(ProcessModuleReferencedExports::Map(exports_map));
  }
  None
}

#[allow(clippy::too_many_arguments)]
fn collect_active_dependencies(
  block_id: ModuleOrAsyncDependenciesBlock,
  runtime: &SharedRuntimeSpec,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
  global: bool,
  dependencies: &mut Vec<(DependencyId, ModuleIdentifier)>,
) -> Vec<ProcessBlockTask> {
  let mut q = vec![];
  let mut queue = VecDeque::new();
  dependencies.clear();
  let runtime_spec = runtime.as_deref();
  // The same block may be revisited after usage changes or for another runtime.
  let mut import_state =
    import_specifier_conditions(runtime_spec, module_graph, exports_info_artifact);
  let mut current = match block_id {
    ModuleOrAsyncDependenciesBlock::Module(module) => {
      let block = module_graph
        .module_by_identifier(&module)
        .expect("should have module");
      (block.get_blocks(), block.get_dependency_ids())
    }
    ModuleOrAsyncDependenciesBlock::AsyncDependenciesBlock(id) => {
      let block = module_graph.block_by_id_expect(&id);
      (block.get_blocks(), block.get_dependency_ids())
    }
  };
  loop {
    let (blocks, block_dependencies) = current;
    for &dep_id in block_dependencies {
      let Some(connection) = module_graph.connection_by_dependency_id(&dep_id) else {
        continue;
      };
      let active_state = connection.active_state_with(
        module_graph,
        runtime_spec,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
        &mut import_state,
      );

      match active_state {
        ConnectionState::Active(false) => {
          continue;
        }
        ConnectionState::TransitiveOnly => {
          q.push((
            ModuleOrAsyncDependenciesBlock::Module(*connection.module_identifier()),
            runtime.clone(),
            false,
          ));
          continue;
        }
        _ => {}
      }
      dependencies.push((dep_id, *connection.module_identifier()));
    }
    for block in blocks {
      if !global && let Some(GroupOptions::Entrypoint(options)) = block.get_group_options() {
        let runtime = RuntimeSpec::from_entry_options(options).map(Arc::new);
        q.push((
          ModuleOrAsyncDependenciesBlock::AsyncDependenciesBlock(block.identifier()),
          runtime,
          true,
        ));
      } else {
        queue.push_back(block);
      }
    }
    let Some(next) = queue.pop_front() else {
      break;
    };
    current = (next.get_blocks(), next.get_dependency_ids());
  }

  q
}

fn get_dependency_referenced_exports(
  dep: &dyn Dependency,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
  runtime: Option<&RuntimeSpec>,
) -> Option<Vec<ReferencedExport>> {
  if let Some(md) = dep.as_module_dependency() {
    Some(md.get_referenced_exports(
      module_graph,
      module_graph_cache,
      exports_info_artifact,
      runtime,
    ))
  } else if dep.as_context_dependency().is_some() {
    Some(vec![ReferencedExport::default()])
  } else {
    None
  }
}

fn process_referenced_module_without_nested(
  module_id: ModuleIdentifier,
  is_exports_type_unset: bool,
  is_side_effect_free: bool,
  exports_info: &mut ExportsInfoData,
  (runtime, force_side_effects, used_exports): NonNestedTask,
) -> Option<ProcessBlockTask> {
  let block = ModuleOrAsyncDependenciesBlock::Module(module_id);
  if used_exports.is_empty() {
    if !force_side_effects && is_side_effect_free {
      return None;
    }
    return exports_info
      .set_used_for_side_effects_only(runtime.as_deref())
      .then_some((block, runtime, false));
  }
  if is_exports_type_unset {
    return exports_info
      .set_used_without_info(runtime.as_deref())
      .then_some((block, None, false));
  }

  // A flat task only ever enqueues (block, runtime, false). Those consecutive
  // duplicates collapse in Queue. Apply every update, including flags, before
  // emitting the single possible successor. Nested paths can change owners.
  let mut changed = false;
  for reference in used_exports {
    if reference.name.is_empty() {
      changed |= exports_info.set_used_in_unknown_way(runtime.as_deref());
      continue;
    }
    let export_info = exports_info.ensure_owned_export_info(&reference.name[0]);
    if reference.ns_access() {
      export_info.set_ns_access(true);
    }
    if !reference.can_mangle() {
      export_info.set_can_mangle_use(Some(false));
    }
    if !reference.can_inline() {
      export_info.set_can_inline_use(Some(CanInlineUse::No));
    } else if export_info.can_inline_use() == Some(CanInlineUse::HasInfo) {
      export_info.set_can_inline_use(Some(CanInlineUse::Yes));
    }
    changed |= export_info.set_used_conditionally(
      |v| v != &UsageState::Used,
      UsageState::Used,
      runtime.as_deref(),
    );
  }
  changed.then_some((block, runtime, false))
}
