use super::{TaskContext, process_dependencies::ProcessDependenciesTask};
use crate::{
  ModuleIdentifier,
  compilation::build_module_graph::{ModuleToLazyMake, lazy_barrel_artifact::ForwardedIdSet},
  module_graph::ModuleGraph,
  utils::task_loop::Task,
};

pub fn process_unlazy_dependencies(
  module_to_lazy_make: &mut ModuleToLazyMake,
  module_graph: &mut ModuleGraph,
  original_module_identifier: ModuleIdentifier,
  forwarded_ids: ForwardedIdSet,
) -> Vec<Box<dyn Task<TaskContext>>> {
  module_to_lazy_make
    .propagate_forwarded_ids(original_module_identifier, forwarded_ids, module_graph)
    .into_iter()
    .map(|(original_module_identifier, dependencies)| {
      Box::new(ProcessDependenciesTask {
        dependencies,
        original_module_identifier,
        from_unlazy: true,
      }) as Box<dyn Task<TaskContext>>
    })
    .collect()
}
