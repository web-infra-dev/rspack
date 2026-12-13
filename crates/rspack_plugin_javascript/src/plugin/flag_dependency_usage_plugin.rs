use std::{
  collections::{VecDeque, hash_map::Entry},
  hash::{Hash, Hasher},
  ops::Deref,
  sync::{Arc, OnceLock},
};

use rayon::prelude::*;
use rspack_collections::IdentifierMap;
use rspack_core::{
  AsyncDependenciesBlockIdentifier, BuildMetaExportsType, CanInlineUse, Compilation,
  CompilationOptimizeDependencies, ConnectionState, ContextTypePrefix, DependenciesBlock,
  DependencyId, DependencyType, ExportProvided, ExportsInfo, ExportsInfoArtifact, ExportsInfoData,
  GroupOptions, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier, Plugin, ReferencedExport,
  ReferencedExportFlags, ReferencedExportPath, RuntimeSpec, SideEffectsOptimizeArtifact,
  SideEffectsStateArtifact, UsageState, build_module_graph::BuildModuleGraphArtifact,
  get_entry_runtime, incremental::IncrementalPasses, is_exports_object_referenced,
  is_no_exports_referenced, module_declared_side_effect_free,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_util::{fx_hash::FxDashSet, queue::Queue};
use rustc_hash::FxHashMap as HashMap;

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

type UsedNamespaces = OnceLock<FxDashSet<(ExportsInfo, NamespaceRuntime)>>;

struct NamespaceRuntime(SharedRuntimeSpec);

impl PartialEq for NamespaceRuntime {
  fn eq(&self, other: &Self) -> bool {
    match (self.0.as_deref(), other.0.as_deref()) {
      (Some(left), Some(right)) => std::ptr::eq(left, right) || left.deref() == right.deref(),
      (None, None) => true,
      _ => false,
    }
  }
}

impl Eq for NamespaceRuntime {}

impl Hash for NamespaceRuntime {
  fn hash<H: Hasher>(&self, state: &mut H) {
    // The precomputed key can be shared by different sets of runtime names.
    self.0.hash(state);
  }
}

struct ModuleTasks {
  blocks: Vec<ProcessBlockTask>,
  nested: Vec<NestedTask>,
  non_nested: Vec<(ModuleIdentifier, NonNestedTask)>,
  namespace_escapes: Vec<(ModuleIdentifier, Option<ModuleIdentifier>)>,
}

#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
enum ModuleOrAsyncDependenciesBlock {
  Module(ModuleIdentifier),
  AsyncDependenciesBlock(AsyncDependenciesBlockIdentifier),
}

#[derive(Debug, Clone)]
enum ProcessModuleReferencedExports {
  Map(HashMap<ReferencedExportPath, ReferencedExportFlags>),
  ExtendRef(Vec<ReferencedExport>),
}

#[allow(unused)]
pub struct FlagDependencyUsagePluginProxy<'a> {
  global: bool,
  compilation: &'a Compilation,
  build_module_graph_artifact: &'a mut BuildModuleGraphArtifact,
  exports_info_artifact: &'a mut ExportsInfoArtifact,
  exports_info_module_map: HashMap<ExportsInfo, ModuleIdentifier>,
  // An absent origin identifies a namespace that must keep its original names.
  namespace_escape_origins: IdentifierMap<Option<ModuleIdentifier>>,
  used_namespaces: UsedNamespaces,
}

#[allow(unused)]
impl<'a> FlagDependencyUsagePluginProxy<'a> {
  pub fn new(
    global: bool,
    compilation: &'a Compilation,
    build_module_graph_artifact: &'a mut BuildModuleGraphArtifact,
    exports_info_artifact: &'a mut ExportsInfoArtifact,
  ) -> Self {
    Self {
      global,
      compilation,
      build_module_graph_artifact,
      exports_info_artifact,
      exports_info_module_map: HashMap::default(),
      namespace_escape_origins: IdentifierMap::default(),
      used_namespaces: UsedNamespaces::default(),
    }
  }

  fn mangle_escaping_namespace(&self, module_id: &ModuleIdentifier) -> bool {
    self
      .compilation
      .options
      .optimization
      .mangle_exports
      .is_enable()
      && !matches!(self.namespace_escape_origins.get(module_id), Some(None))
  }

  async fn apply(&mut self) {
    let side_effects_state_artifact = self
      .build_module_graph_artifact
      .side_effects_state_artifact
      .clone();
    let mut module_graph = self.build_module_graph_artifact.get_module_graph_mut();
    self.exports_info_artifact.reset_all_exports_info_used();

    for (_, mgm) in module_graph.module_graph_modules() {
      self.exports_info_module_map.insert(
        self
          .exports_info_artifact
          .get_exports_info(&mgm.module_identifier),
        mgm.module_identifier,
      );
    }
    let mut q = Queue::new();
    let mg = &mut *module_graph;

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
    // SAFETY: we can make sure that entries will not be used other place at the same time,
    // this take is aiming to avoid use self ref and mut ref at the same time;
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
        self.process_entry_dependency(dep, runtime.clone(), &side_effects_state_artifact, &mut q);
      }
      for &dep in entry.include_dependencies.iter() {
        self.process_entry_dependency(dep, runtime.clone(), &side_effects_state_artifact, &mut q);
      }
    }
    let global_runtime = global_runtime.map(Arc::new);
    for dep in self.compilation.global_entry.dependencies.clone() {
      self.process_entry_dependency(
        dep,
        global_runtime.clone(),
        &side_effects_state_artifact,
        &mut q,
      );
    }
    for dep in self.compilation.global_entry.include_dependencies.clone() {
      self.process_entry_dependency(
        dep,
        global_runtime.clone(),
        &side_effects_state_artifact,
        &mut q,
      );
    }

    loop {
      let mut batch = vec![];
      while let Some(task) = q.dequeue() {
        batch.push(task);
      }

      self.compilation.module_graph_cache_artifact.freeze();
      let module_graph = self.build_module_graph_artifact.get_module_graph();

      // Collect and partition referenced exports in one read-only parallel pass.
      let collected = batch
        .into_par_iter()
        .map(|(block_id, runtime, force_side_effects)| {
          self.collect_module_tasks(
            module_graph,
            &side_effects_state_artifact,
            block_id,
            &runtime,
            force_side_effects,
          )
        })
        .collect::<Vec<_>>();

      let mut nested_tasks = vec![];
      let mut non_nested_tasks: IdentifierMap<Vec<NonNestedTask>> =
        IdentifierMap::with_capacity_and_hasher(collected.len(), Default::default());
      for ModuleTasks {
        blocks,
        nested,
        non_nested,
        namespace_escapes,
      } in collected
      {
        // An original-name wrapper created by each importer would break namespace identity.
        for (module, origin) in namespace_escapes {
          self
            .namespace_escape_origins
            .entry(module)
            .and_modify(|first_origin| {
              if *first_origin != origin {
                *first_origin = None;
              }
            })
            .or_insert(origin);
        }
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
        let mg = self.build_module_graph_artifact.get_module_graph();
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
            let module = mg
              .module_by_identifier(&module_id)
              .expect("should have module");
            let exports_type = module.build_meta().exports_type();
            let is_side_effect_free =
              module_declared_side_effect_free(module.as_ref()).unwrap_or_default();

            let mangle_escaping_namespace = self.mangle_escaping_namespace(&module_id);
            let mut res = vec![];
            for (runtime, force_side_effects, exports) in tasks {
              let module_res = process_referenced_module_without_nested(
                module_id,
                exports_type,
                is_side_effect_free,
                mangle_escaping_namespace,
                &self.used_namespaces,
                &mut exports_info,
                exports,
                runtime,
                force_side_effects,
              );
              res.extend(module_res);
            }
            (exports_info, res)
          })
          .collect::<Vec<_>>()
      };

      {
        // after processing, we will set the exports info data back to the module graph
        let mut mg = self.build_module_graph_artifact.get_module_graph_mut();
        for (exports_info, res) in non_nested_res {
          for i in res {
            q.enqueue(i);
          }

          self
            .exports_info_artifact
            .set_exports_info_by_id(exports_info.id(), exports_info);
        }
      }

      // for nested tasks, just process them one by one to prevent conflicts while modifying the exports info data
      for (runtime, force_side_effects, module_id, exports_info, referenced_exports) in nested_tasks
      {
        let res = self.process_referenced_module(
          exports_info,
          module_id,
          referenced_exports,
          runtime,
          force_side_effects,
          &side_effects_state_artifact,
        );
        for i in res {
          q.enqueue(i);
        }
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
    side_effects_state_artifact: &SideEffectsStateArtifact,
    block_id: ModuleOrAsyncDependenciesBlock,
    runtime: &SharedRuntimeSpec,
    force_side_effects: bool,
  ) -> ModuleTasks {
    let compilation = self.compilation;

    let (dependencies, blocks) = collect_active_dependencies(
      block_id,
      runtime,
      module_graph,
      &compilation.module_graph_cache_artifact,
      side_effects_state_artifact,
      self.exports_info_artifact,
      self.global,
    );
    let mut map = IdentifierMap::with_capacity_and_hasher(dependencies.len(), Default::default());
    let mut namespace_escapes = vec![];
    let track_namespace_escapes = compilation.options.optimization.mangle_exports.is_enable();

    for (dep_id, module_id) in dependencies {
      let referenced_exports_result = get_dependency_referenced_exports(
        dep_id,
        module_graph,
        &compilation.module_graph_cache_artifact,
        self.exports_info_artifact,
        runtime.as_deref(),
      );

      compilation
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

      if let Some(referenced_exports) = referenced_exports_result {
        if track_namespace_escapes
          && matches!(referenced_exports.as_slice(), [export] if export.is_mangleable_namespace())
        {
          namespace_escapes.push((module_id, module_graph.get_parent_module(&dep_id).copied()));
        }

        // An active import() must evaluate its target even when no exports are
        // read and package metadata declares the target side-effect-free.
        let force_evaluation = matches!(
          module_graph.dependency_by_id(&dep_id).dependency_type(),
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
      namespace_escapes,
    }
  }

  fn process_entry_dependency(
    &mut self,
    dep: DependencyId,
    runtime: SharedRuntimeSpec,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    queue: &mut Queue<ProcessBlockTask>,
  ) {
    if let Some(module) = self
      .build_module_graph_artifact
      .get_module_graph()
      .module_graph_module_by_dependency_id(&dep)
    {
      let mg = self.build_module_graph_artifact.get_module_graph();
      let exports_info = self
        .exports_info_artifact
        .get_exports_info(&module.module_identifier);
      let res = self.process_referenced_module(
        exports_info,
        module.module_identifier,
        vec![],
        runtime,
        true,
        side_effects_state_artifact,
      );
      for i in res {
        queue.enqueue(i);
      }
    }
  }

  fn process_referenced_module(
    &mut self,
    mgm_exports_info: ExportsInfo,
    module_id: ModuleIdentifier,
    used_exports: Vec<ReferencedExport>,
    runtime: SharedRuntimeSpec,
    force_side_effects: bool,
    side_effects_state_artifact: &SideEffectsStateArtifact,
  ) -> Vec<ProcessBlockTask> {
    let mut queue = vec![];
    let mangle_escaping_namespace = self.mangle_escaping_namespace(&module_id);
    let mut module_graph = self.build_module_graph_artifact.get_module_graph_mut();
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
          queue.push((
            ModuleOrAsyncDependenciesBlock::Module(module_id),
            None,
            false,
          ));
        }
        return queue;
      }

      for used_export_info in used_exports {
        let mangleable_namespace = used_export_info.is_mangleable_namespace()
          && mangle_escaping_namespace
          && module.build_meta().exports_type() == BuildMetaExportsType::Namespace;
        let can_mangle = used_export_info.can_mangle();
        let can_inline = used_export_info.can_inline();
        let ns_access = used_export_info.ns_access();
        let used_exports = used_export_info.name;
        if used_exports.is_empty() {
          let flag = process_namespace_reference(
            mgm_exports_info.as_data_mut(self.exports_info_artifact),
            &runtime,
            mangleable_namespace,
            &self.used_namespaces,
          );

          if flag {
            queue.push((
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
                  self
                    .exports_info_module_map
                    .get(&current_exports_info)
                    .copied()
                };
                if let Some(current_module) = current_module {
                  queue.push((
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
                self
                  .exports_info_module_map
                  .get(&current_exports_info)
                  .copied()
              };
              if let Some(current_module) = current_module {
                queue.push((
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
        return queue;
      }
      let changed_flag = mgm_exports_info
        .as_data_mut(self.exports_info_artifact)
        .set_used_for_side_effects_only(runtime.as_deref());
      if changed_flag {
        queue.push((
          ModuleOrAsyncDependenciesBlock::Module(module_id),
          runtime,
          false,
        ));
      }
    }
    queue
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
  proxy.apply().await;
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
  if matches!(
    &old_referenced_exports,
    Some(ProcessModuleReferencedExports::ExtendRef(exports))
      if is_exports_object_referenced(exports) && !exports[0].is_mangleable_namespace()
  ) {
    return old_referenced_exports;
  }
  if old_referenced_exports.is_none()
    || matches!(old_referenced_exports, Some(ProcessModuleReferencedExports::ExtendRef(ref v)) if is_no_exports_referenced(v))
    || (is_exports_object_referenced(&referenced_exports)
      && !referenced_exports[0].is_mangleable_namespace())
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

fn collect_active_dependencies(
  block_id: ModuleOrAsyncDependenciesBlock,
  runtime: &SharedRuntimeSpec,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
  global: bool,
) -> (Vec<(DependencyId, ModuleIdentifier)>, Vec<ProcessBlockTask>) {
  let mut q = vec![];
  let mut queue = VecDeque::new();
  let mut dependencies = vec![];
  queue.push_back(block_id);
  let runtime_spec = runtime.as_deref();
  while let Some(block_id) = queue.pop_front() {
    let (blocks, block_dependencies) = match block_id {
      ModuleOrAsyncDependenciesBlock::Module(module) => {
        let block = module_graph
          .module_by_identifier(&module)
          .expect("should have module");
        (block.get_blocks(), block.get_dependency_ids())
      }
      ModuleOrAsyncDependenciesBlock::AsyncDependenciesBlock(async_dependencies_block_id) => {
        let block = module_graph
          .block_by_id(&async_dependencies_block_id)
          .expect("should have module");
        (block.get_blocks(), block.get_dependency_ids())
      }
    };
    for &dep_id in block_dependencies {
      let Some(connection) = module_graph.connection_by_dependency_id(&dep_id) else {
        continue;
      };
      let active_state = connection.active_state(
        module_graph,
        runtime_spec,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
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
    for block_id in blocks {
      let block = module_graph
        .block_by_id(block_id)
        .expect("should have block");
      if !global && let Some(GroupOptions::Entrypoint(options)) = block.get_group_options() {
        let runtime = RuntimeSpec::from_entry_options(options).map(Arc::new);
        q.push((
          ModuleOrAsyncDependenciesBlock::AsyncDependenciesBlock(*block_id),
          runtime,
          true,
        ));
      } else {
        queue.push_back(ModuleOrAsyncDependenciesBlock::AsyncDependenciesBlock(
          *block_id,
        ));
      }
    }
  }

  (dependencies, q)
}

fn get_dependency_referenced_exports(
  dep_id: DependencyId,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
  runtime: Option<&RuntimeSpec>,
) -> Option<Vec<ReferencedExport>> {
  let dep = module_graph.dependency_by_id(&dep_id);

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

#[allow(clippy::too_many_arguments)]
fn process_referenced_module_without_nested(
  module_id: ModuleIdentifier,
  exports_type: BuildMetaExportsType,
  is_side_effect_free: bool,
  mangle_escaping_namespaces: bool,
  used_namespaces: &UsedNamespaces,
  exports_info: &mut ExportsInfoData,
  used_exports: Vec<ReferencedExport>,
  runtime: SharedRuntimeSpec,
  force_side_effects: bool,
) -> Vec<ProcessBlockTask> {
  let mut queue = vec![];
  if !used_exports.is_empty() {
    if exports_type == BuildMetaExportsType::Unset {
      let flag = exports_info.set_used_without_info(runtime.as_deref());
      if flag {
        queue.push((
          ModuleOrAsyncDependenciesBlock::Module(module_id),
          None,
          false,
        ));
      }
      return queue;
    }

    for used_export_info in used_exports {
      let mangleable_namespace = used_export_info.is_mangleable_namespace()
        && mangle_escaping_namespaces
        && exports_type == BuildMetaExportsType::Namespace;
      let can_mangle = used_export_info.can_mangle();
      let can_inline = used_export_info.can_inline();
      let ns_access = used_export_info.ns_access();
      let used_exports = used_export_info.name;
      if used_exports.is_empty() {
        let flag = process_namespace_reference(
          exports_info,
          &runtime,
          mangleable_namespace,
          used_namespaces,
        );

        if flag {
          queue.push((
            ModuleOrAsyncDependenciesBlock::Module(module_id),
            runtime.clone(),
            false,
          ));
        }
      } else {
        let used_export = &used_exports[0];
        let export_info = exports_info.ensure_owned_export_info(used_export);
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

        let changed_flag = export_info.set_used_conditionally(
          |v| v != &UsageState::Used,
          UsageState::Used,
          runtime.as_deref(),
        );
        if changed_flag {
          queue.push((
            ModuleOrAsyncDependenciesBlock::Module(module_id),
            runtime.clone(),
            false,
          ));
        }
      }
    }
  } else {
    if !force_side_effects && is_side_effect_free {
      return queue;
    }
    let changed_flag = exports_info.set_used_for_side_effects_only(runtime.as_deref());
    if changed_flag {
      queue.push((
        ModuleOrAsyncDependenciesBlock::Module(module_id),
        runtime,
        false,
      ));
    }
  }
  queue
}

fn process_namespace_reference(
  exports_info: &mut ExportsInfoData,
  runtime: &SharedRuntimeSpec,
  mangleable_namespace: bool,
  used_namespaces: &UsedNamespaces,
) -> bool {
  if !mangleable_namespace
    || !matches!(
      exports_info.other_exports_info().provided(),
      Some(ExportProvided::NotProvided)
    )
  {
    return exports_info.set_used_in_unknown_way(runtime.as_deref());
  }

  // An explicit empty runtime can report a new change on every write.
  if !runtime.as_ref().is_some_and(|runtime| runtime.is_empty())
    && !used_namespaces
      .get_or_init(FxDashSet::default)
      .insert((exports_info.id(), NamespaceRuntime(runtime.clone())))
  {
    return false;
  }

  let runtime = runtime.as_deref();
  let mut changed = exports_info.set_all_known_exports_used(runtime);
  // Preserve the namespace marker even though other exports are no longer used in an unknown way.
  changed |= exports_info
    .ensure_owned_export_info(&"__esModule".into())
    .set_used(UsageState::Used, runtime);
  for export_info in exports_info.exports_mut().values_mut() {
    // Namespace member accesses must retain real bindings, including delete expressions.
    if export_info.can_inline_use() != Some(CanInlineUse::No) {
      export_info.set_can_inline_use(Some(CanInlineUse::No));
      changed = true;
    }
  }
  changed
}
