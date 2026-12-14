use std::{collections::VecDeque, rc::Rc};

use rspack_cacheable::{
  cacheable,
  with::{AsMap, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_intern::Atom;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{DependencyId, DependencyRef, ModuleGraph, ModuleIdentifier};

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub enum ForwardId {
  All,
  Id(Atom),
  Empty,
}

#[cacheable]
#[derive(Debug, Clone)]
pub(crate) enum ForwardedIdSet {
  All,
  IdSet(#[cacheable(with=AsVec<AsPreset>)] FxHashSet<Atom>),
}

impl ForwardedIdSet {
  fn is_empty(&self) -> bool {
    match self {
      Self::All => false,
      Self::IdSet(set) => set.is_empty(),
    }
  }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LazyRole {
  LocalExport(Atom),
  NamedReexport(Atom),
  StarReexport,
  StarReexportSideEffect,
  ReexportSideEffect,
}

struct LazyRequest {
  dependencies: Vec<DependencyId>,
  fallback_ids: Option<ForwardedIdSet>,
  fallback_targets: Vec<ModuleIdentifier>,
}

fn request_key(dependency: &DependencyRef) -> Option<Atom> {
  let module_dependency = dependency.as_module_dependency()?;
  Some(match module_dependency.resource_identifier() {
    Some(resource_identifier) => Atom::from(resource_identifier),
    None => Atom::from(format!(
      "{}|{}",
      module_dependency.dependency_type(),
      module_dependency.request()
    )),
  })
}

fn take(
  request_to_dependencies: &mut FxHashMap<Atom, Vec<DependencyId>>,
  request_key: &Atom,
  dependencies: &mut Vec<DependencyId>,
  module_graph: &mut ModuleGraph,
) {
  let Some(group) = request_to_dependencies.remove(request_key) else {
    return;
  };
  dependencies.extend(
    group
      .into_iter()
      .filter(|dependency| module_graph.remove_lazy_dependency(dependency)),
  );
}

#[cacheable]
#[derive(Debug, Default)]
struct LazyDependencies {
  #[cacheable(with=AsMap<AsPreset, AsPreset>)]
  forward_id_to_request: FxHashMap<Atom, Atom>,
  #[cacheable(with=AsMap<AsPreset>)]
  request_to_dependencies: FxHashMap<Atom, Vec<DependencyId>>,
  #[cacheable(with=AsVec<AsPreset>)]
  terminal_forward_ids: FxHashSet<Atom>,
  star_dependencies: Vec<DependencyId>,
}

impl LazyDependencies {
  fn create(dependencies: &[DependencyRef], module_graph: &mut ModuleGraph) -> Option<Self> {
    let mut info: Option<Self> = None;
    let mut local_ids = FxHashSet::default();

    for dependency in dependencies {
      let Some(role) = dependency.lazy_role() else {
        continue;
      };
      match role {
        LazyRole::LocalExport(name) => {
          local_ids.insert(name);
        }
        LazyRole::StarReexport | LazyRole::StarReexportSideEffect => {
          let info = info.get_or_insert_default();
          info.star_dependencies.push(*dependency.id());
          module_graph.add_lazy_dependency(*dependency.id());
        }
        LazyRole::ReexportSideEffect => {
          let Some(key) = request_key(dependency) else {
            continue;
          };
          let info = info.get_or_insert_default();
          info.add_lazy(key, *dependency.id(), module_graph);
        }
        LazyRole::NamedReexport(name) => {
          let Some(key) = request_key(dependency) else {
            continue;
          };
          let info = info.get_or_insert_default();
          info.forward_id_to_request.insert(name, key.clone());
          info.add_lazy(key, *dependency.id(), module_graph);
        }
      }
    }

    let mut info = info?;
    info.terminal_forward_ids = local_ids;
    Some(info)
  }

  fn add_lazy(&mut self, key: Atom, dependency: DependencyId, module_graph: &mut ModuleGraph) {
    self
      .request_to_dependencies
      .entry(key)
      .or_default()
      .push(dependency);
    module_graph.add_lazy_dependency(dependency);
  }

  fn has_star_reexports(&self) -> bool {
    !self.star_dependencies.is_empty()
  }

  fn activate_star_reexports(
    &self,
    dependencies: &mut Vec<DependencyId>,
    module_graph: &mut ModuleGraph,
  ) {
    dependencies.extend(
      self
        .star_dependencies
        .iter()
        .copied()
        .filter(|dependency| module_graph.remove_lazy_dependency(dependency)),
    );
  }

  fn star_targets(&self, module_graph: &ModuleGraph) -> Vec<ModuleIdentifier> {
    self
      .star_dependencies
      .iter()
      .filter_map(|dependency| module_graph.get_resolved_module(dependency))
      .copied()
      .collect::<IdentifierSet>()
      .into_iter()
      .collect()
  }

  fn is_known_id(&self, id: &Atom) -> bool {
    self.forward_id_to_request.contains_key(id) || self.terminal_forward_ids.contains(id)
  }

  fn references_local(&self, ids: &ForwardedIdSet) -> bool {
    match ids {
      ForwardedIdSet::All => false,
      ForwardedIdSet::IdSet(ids) => ids.iter().any(|id| self.terminal_forward_ids.contains(id)),
    }
  }

  fn is_exhausted(&self) -> bool {
    self.request_to_dependencies.is_empty() && self.star_dependencies.is_empty()
  }

  fn has_lazy_dependencies(&self, module_graph: &ModuleGraph) -> bool {
    !self.request_to_dependencies.is_empty()
      || self
        .star_dependencies
        .iter()
        .any(|dependency| module_graph.is_lazy_dependency(dependency))
  }

  fn request(&mut self, ids: &ForwardedIdSet, module_graph: &mut ModuleGraph) -> LazyRequest {
    let mut dependencies = vec![];
    let fallback_ids = match ids {
      ForwardedIdSet::All => {
        self.activate_star_reexports(&mut dependencies, module_graph);
        for (_, group) in self.request_to_dependencies.drain() {
          dependencies.extend(
            group
              .into_iter()
              .filter(|dependency| module_graph.remove_lazy_dependency(dependency)),
          );
        }
        self.has_star_reexports().then_some(ForwardedIdSet::All)
      }
      ForwardedIdSet::IdSet(ids) => self
        .take_ids(ids, &mut dependencies, module_graph)
        .map(ForwardedIdSet::IdSet),
    };
    let fallback_targets = if fallback_ids.is_some() {
      self.star_targets(module_graph)
    } else {
      vec![]
    };
    LazyRequest {
      dependencies,
      fallback_ids,
      fallback_targets,
    }
  }

  fn take_ids(
    &mut self,
    ids: &FxHashSet<Atom>,
    dependencies: &mut Vec<DependencyId>,
    module_graph: &mut ModuleGraph,
  ) -> Option<FxHashSet<Atom>> {
    let mut unknown_ids: Option<FxHashSet<Atom>> = None;
    for id in ids {
      if self.terminal_forward_ids.contains(id) {
        continue;
      }
      if let Some(key) = self.forward_id_to_request.get(id) {
        take(
          &mut self.request_to_dependencies,
          key,
          dependencies,
          module_graph,
        );
      } else if self.has_star_reexports() && id.as_str() != "default" {
        unknown_ids.get_or_insert_default().insert(id.clone());
      }
    }
    if unknown_ids.is_some() {
      self.activate_star_reexports(dependencies, module_graph);
    }
    unknown_ids
  }
}

#[cacheable]
#[derive(Debug)]
pub struct LazyMakeState {
  forwarded_ids: ForwardedIdSet,
  lazy_dependencies: Option<Box<LazyDependencies>>,
}

#[derive(Debug, Default)]
pub struct ModuleToLazyMake {
  /// Expand a barrel before its local exports make its factory observable.
  /// Enabled by lazy compilation to avoid changing that factory on activation.
  pub eager_on_local_reference: bool,
  pub eager_on_star_reexports: bool,
  modules: IdentifierMap<LazyMakeState>,
  updated_modules: IdentifierSet,
}

impl ModuleToLazyMake {
  pub fn classify(
    &mut self,
    module_graph: &mut ModuleGraph,
    module: ModuleIdentifier,
    dependencies: &[DependencyRef],
    side_effect_free: bool,
  ) -> bool {
    if !side_effect_free {
      self.modules.remove(&module);
      return false;
    }
    if self
      .modules
      .get(&module)
      .is_some_and(|state| matches!(state.forwarded_ids, ForwardedIdSet::All))
    {
      self.modules.remove(&module);
      return false;
    }
    let Some(mut info) = LazyDependencies::create(dependencies, module_graph) else {
      self.modules.remove(&module);
      return false;
    };
    let mut forwarded_ids = self
      .modules
      .remove(&module)
      .map_or(ForwardedIdSet::IdSet(Default::default()), |state| {
        state.forwarded_ids
      });
    self.pull_star_parent_ids(&module, &mut forwarded_ids, module_graph);
    if self.eager_on_local_reference && info.references_local(&forwarded_ids) {
      forwarded_ids = ForwardedIdSet::All;
    }
    info.request(&forwarded_ids, module_graph);
    let has_lazy_dependencies = info.has_lazy_dependencies(module_graph);
    if !matches!(forwarded_ids, ForwardedIdSet::All) && !info.is_exhausted() {
      self.modules.insert(
        module,
        LazyMakeState {
          forwarded_ids,
          lazy_dependencies: Some(Box::new(info)),
        },
      );
    }
    has_lazy_dependencies
  }

  fn pull_star_parent_ids(
    &self,
    module: &ModuleIdentifier,
    forwarded_ids: &mut ForwardedIdSet,
    module_graph: &ModuleGraph,
  ) {
    if self.eager_on_star_reexports {
      return;
    }
    for connection in module_graph.get_incoming_connections(module) {
      let ForwardedIdSet::IdSet(ids) = forwarded_ids else {
        return;
      };
      if module_graph
        .dependency_by_id(&connection.dependency_id)
        .lazy_role()
        != Some(LazyRole::StarReexport)
      {
        continue;
      }
      let pulled = module_graph
        .get_parent_module(&connection.dependency_id)
        .is_some_and(|parent| self.extend_star_parent_ids(parent, ids));
      if !pulled {
        *forwarded_ids = ForwardedIdSet::All;
      }
    }
  }

  fn extend_star_parent_ids(&self, parent: &ModuleIdentifier, ids: &mut FxHashSet<Atom>) -> bool {
    let Some(parent_state) = self.modules.get(parent) else {
      return false;
    };
    let ForwardedIdSet::IdSet(parent_ids) = &parent_state.forwarded_ids else {
      return false;
    };
    let parent_info = parent_state.lazy_dependencies.as_ref();
    ids.extend(
      parent_ids
        .iter()
        .filter(|id| {
          id.as_str() != "default"
            && !parent_info.is_some_and(|parent_info| parent_info.is_known_id(id))
        })
        .cloned(),
    );
    true
  }

  pub fn record_pending_forwarded_ids(
    &mut self,
    module: ModuleIdentifier,
    dependencies: &[DependencyRef],
    module_graph: &ModuleGraph,
  ) {
    if self
      .modules
      .get(&module)
      .is_some_and(|state| matches!(state.forwarded_ids, ForwardedIdSet::All))
    {
      return;
    }
    let ids = self.resolve_forwarded_ids(dependencies, module_graph, false);
    if ids.is_empty() {
      return;
    }
    match self.modules.get_mut(&module) {
      Some(state) => {
        merge_forwarded_ids(&mut state.forwarded_ids, &ids);
      }
      None => {
        self.modules.insert(
          module,
          LazyMakeState {
            forwarded_ids: ids,
            lazy_dependencies: None,
          },
        );
      }
    }
  }

  pub(crate) fn resolve_unlazy_ids(
    &self,
    original_module: ModuleIdentifier,
    dependencies: &[DependencyRef],
    module_graph: &ModuleGraph,
  ) -> Option<ForwardedIdSet> {
    if self
      .modules
      .get(&original_module)
      .is_none_or(|state| matches!(state.forwarded_ids, ForwardedIdSet::All))
    {
      return None;
    }
    Some(self.resolve_forwarded_ids(dependencies, module_graph, true))
  }

  pub(crate) fn unlazy_dependencies(
    &mut self,
    original_module: ModuleIdentifier,
    ids: ForwardedIdSet,
    module_graph: &mut ModuleGraph,
  ) -> Vec<(ModuleIdentifier, Vec<DependencyId>)> {
    self.propagate_forwarded_ids(original_module, ids, module_graph)
  }

  fn resolve_forwarded_ids(
    &self,
    dependencies: &[DependencyRef],
    module_graph: &ModuleGraph,
    pull_star_parents: bool,
  ) -> ForwardedIdSet {
    let mut ids = FxHashSet::default();
    for dependency in dependencies {
      if !self.eager_on_star_reexports && dependency.lazy_role() == Some(LazyRole::StarReexport) {
        if !pull_star_parents {
          continue;
        }
        let pulled = module_graph
          .get_parent_module(dependency.id())
          .is_some_and(|parent| self.extend_star_parent_ids(parent, &mut ids));
        if pulled {
          continue;
        }
      }
      match dependency.forward_id() {
        ForwardId::All => return ForwardedIdSet::All,
        ForwardId::Id(id) => {
          ids.insert(id);
        }
        ForwardId::Empty => {}
      }
    }
    ForwardedIdSet::IdSet(ids)
  }

  fn propagate_forwarded_ids(
    &mut self,
    module: ModuleIdentifier,
    ids: ForwardedIdSet,
    module_graph: &mut ModuleGraph,
  ) -> Vec<(ModuleIdentifier, Vec<DependencyId>)> {
    let mut activated = vec![];
    let mut queue = VecDeque::new();
    queue.push_back((module, Rc::new(ids)));

    while let Some((module, ids)) = queue.pop_front() {
      if ids.is_empty() {
        continue;
      }
      let Some(state) = self.modules.get_mut(&module) else {
        continue;
      };
      let ids = if self.eager_on_local_reference
        && let Some(info) = &state.lazy_dependencies
        && info.references_local(&ids)
      {
        &ForwardedIdSet::All
      } else {
        ids.as_ref()
      };
      let Some(new_ids) = merge_forwarded_ids(&mut state.forwarded_ids, ids) else {
        continue;
      };
      let Some(info) = &mut state.lazy_dependencies else {
        continue;
      };
      self.updated_modules.insert(module);
      let LazyRequest {
        dependencies,
        fallback_ids,
        fallback_targets,
      } = info.request(&new_ids, module_graph);
      let should_remove = matches!(state.forwarded_ids, ForwardedIdSet::All) || info.is_exhausted();
      if should_remove {
        self.modules.remove(&module);
      }
      if !dependencies.is_empty() {
        activated.push((module, dependencies));
      }
      if let Some(fallback_ids) = fallback_ids {
        let fallback_ids = Rc::new(fallback_ids);
        for target in fallback_targets {
          queue.push_back((target, Rc::clone(&fallback_ids)));
        }
      }
    }
    activated
  }

  pub fn get_lazy_state(&self, module: &ModuleIdentifier) -> Option<&LazyMakeState> {
    self.modules.get(module)
  }

  pub fn restore_lazy_state(&mut self, module: ModuleIdentifier, state: LazyMakeState) {
    self.modules.insert(module, state);
  }

  pub fn updated_modules(&self) -> &IdentifierSet {
    &self.updated_modules
  }

  pub fn revoke_module(&mut self, module: &ModuleIdentifier) {
    self.modules.remove(module);
    self.updated_modules.remove(module);
  }

  pub fn reset_updated_modules(&mut self) {
    self.updated_modules.clear();
  }
}

fn merge_forwarded_ids(
  forwarded_ids: &mut ForwardedIdSet,
  ids: &ForwardedIdSet,
) -> Option<ForwardedIdSet> {
  let ForwardedIdSet::IdSet(forwarded) = forwarded_ids else {
    return None;
  };
  let ForwardedIdSet::IdSet(ids) = ids else {
    *forwarded_ids = ForwardedIdSet::All;
    return Some(ForwardedIdSet::All);
  };
  let new_ids = ids
    .iter()
    .filter(|id| forwarded.insert((*id).clone()))
    .cloned()
    .collect::<FxHashSet<_>>();
  (!new_ids.is_empty()).then_some(ForwardedIdSet::IdSet(new_ids))
}
