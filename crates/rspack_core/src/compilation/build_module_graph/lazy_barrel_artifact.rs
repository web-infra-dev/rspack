use std::collections::VecDeque;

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
enum ForwardedIdSet {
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
  fallback_dependencies: Vec<DependencyId>,
  has_fallback: bool,
  fallback_targets: IdentifierSet,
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
          info.has_fallback = true;
          info.fallback_dependencies.push(*dependency.id());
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
    let group = self.request_to_dependencies.entry(key).or_default();
    if !group.contains(&dependency) {
      group.push(dependency);
    }
    module_graph.add_lazy_dependency(dependency);
  }

  fn add_fallback_target(&mut self, module: ModuleIdentifier) -> bool {
    self.has_fallback && self.fallback_targets.insert(module)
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

  fn is_empty(&self) -> bool {
    self.request_to_dependencies.is_empty() && self.fallback_dependencies.is_empty()
  }

  fn request(&mut self, ids: &ForwardedIdSet, module_graph: &mut ModuleGraph) -> LazyRequest {
    let mut dependencies = vec![];
    let fallback_ids = match ids {
      ForwardedIdSet::All => {
        dependencies.extend(
          self
            .fallback_dependencies
            .drain(..)
            .filter(|dependency| module_graph.remove_lazy_dependency(dependency)),
        );
        for (_, group) in self.request_to_dependencies.drain() {
          dependencies.extend(
            group
              .into_iter()
              .filter(|dependency| module_graph.remove_lazy_dependency(dependency)),
          );
        }
        self.has_fallback.then_some(ForwardedIdSet::All)
      }
      ForwardedIdSet::IdSet(ids) => self
        .take_ids(ids, &mut dependencies, module_graph)
        .map(ForwardedIdSet::IdSet),
    };
    let fallback_targets = if fallback_ids.is_some() {
      if matches!(ids, ForwardedIdSet::All) {
        std::mem::take(&mut self.fallback_targets)
          .into_iter()
          .collect()
      } else {
        self.fallback_targets.iter().copied().collect()
      }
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
      } else if self.has_fallback {
        dependencies.extend(
          self
            .fallback_dependencies
            .drain(..)
            .filter(|dependency| module_graph.remove_lazy_dependency(dependency)),
        );
        if id.as_str() != "default" {
          unknown_ids.get_or_insert_default().insert(id.clone());
        }
      }
    }
    unknown_ids
  }
}

#[cacheable]
#[derive(Debug)]
pub struct LazyMakeState {
  forwarded_ids: ForwardedIdSet,
  lazy_dependencies: Option<LazyDependencies>,
}

#[derive(Debug, Default)]
pub struct ModuleToLazyMake {
  /// Expand a barrel before its local exports make its factory observable.
  /// Enabled by lazy compilation to avoid changing that factory on activation.
  pub eager_on_local_reference: bool,
  /// Ask `export *` targets for all exports instead of forwarding narrowed names.
  /// Enabled by the module executor whose task tracker assumes a single AddTask target.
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
    let Some(state) = self.modules.get_mut(&module) else {
      self.modules.insert(
        module,
        LazyMakeState {
          forwarded_ids: ForwardedIdSet::IdSet(Default::default()),
          lazy_dependencies: Some(info),
        },
      );
      return true;
    };
    if self.eager_on_local_reference && info.references_local(&state.forwarded_ids) {
      state.forwarded_ids = ForwardedIdSet::All;
    }
    info.request(&state.forwarded_ids, module_graph);
    let has_lazy_dependencies = !info.is_empty();
    if matches!(state.forwarded_ids, ForwardedIdSet::All)
      || (!info.has_fallback && !has_lazy_dependencies)
    {
      self.modules.remove(&module);
    } else {
      state.lazy_dependencies = Some(info);
    }
    has_lazy_dependencies
  }

  pub fn record_pending_forwarded_ids(
    &mut self,
    module: ModuleIdentifier,
    side_effect_free: bool,
    dependencies: &[DependencyRef],
    module_graph: &ModuleGraph,
  ) {
    if !side_effect_free {
      return;
    }
    if self
      .modules
      .get(&module)
      .is_some_and(|state| matches!(state.forwarded_ids, ForwardedIdSet::All))
    {
      return;
    }
    let ids = self.resolve_forwarded_ids(module, dependencies, module_graph);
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

  pub fn unlazy_dependencies(
    &mut self,
    original_module: ModuleIdentifier,
    dependencies: &[DependencyRef],
    module_graph: &mut ModuleGraph,
  ) -> Vec<(ModuleIdentifier, Vec<DependencyId>)> {
    if self
      .modules
      .get(&original_module)
      .is_none_or(|state| matches!(state.forwarded_ids, ForwardedIdSet::All))
    {
      return vec![];
    }
    let ids = self.resolve_forwarded_ids(original_module, dependencies, module_graph);
    self.propagate_forwarded_ids(original_module, ids, module_graph)
  }

  fn resolve_forwarded_ids(
    &mut self,
    module: ModuleIdentifier,
    dependencies: &[DependencyRef],
    module_graph: &ModuleGraph,
  ) -> ForwardedIdSet {
    let mut ids = FxHashSet::default();
    let mut fallback_parent = None;
    for dependency in dependencies {
      if !self.eager_on_star_reexports
        && dependency.lazy_role() == Some(LazyRole::StarReexport)
        && let Some(parent) = module_graph.get_parent_module(dependency.id())
        && let Some(parent_state) = self.modules.get(parent)
      {
        let ForwardedIdSet::IdSet(parent_ids) = &parent_state.forwarded_ids else {
          // Parent already needs all exports
          return ForwardedIdSet::All;
        };
        if *parent != module {
          fallback_parent = Some(*parent);
        }
        let parent_info = parent_state.lazy_dependencies.as_ref();

        // Forward unknown names from parent (`export *` skips `default`)
        ids.extend(
          parent_ids
            .iter()
            .filter(|id| {
              id.as_str() != "default"
                && !parent_info.is_some_and(|parent_info| parent_info.is_known_id(id))
            })
            .cloned(),
        );
        continue;
      }
      match dependency.forward_id() {
        ForwardId::All => return ForwardedIdSet::All,
        ForwardId::Id(id) => {
          ids.insert(id);
        }
        ForwardId::Empty => {}
      }
    }
    if let Some(parent) = fallback_parent
      && let Some(parent_state) = self.modules.get_mut(&parent)
      && let Some(parent_info) = &mut parent_state.lazy_dependencies
      && parent_info.add_fallback_target(module)
    {
      self.updated_modules.insert(parent);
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
    queue.push_back((module, ids));

    while let Some((module, ids)) = queue.pop_front() {
      if ids.is_empty() {
        continue;
      }
      let Some(state) = self.modules.get_mut(&module) else {
        if module_graph.module_by_identifier(&module).is_none()
          && module_graph
            .module_graph_module_by_identifier(&module)
            .is_some()
        {
          self.modules.insert(
            module,
            LazyMakeState {
              forwarded_ids: ids,
              lazy_dependencies: None,
            },
          );
        }
        continue;
      };
      let ids = if self.eager_on_local_reference
        && let Some(info) = &state.lazy_dependencies
        && info.references_local(&ids)
      {
        &ForwardedIdSet::All
      } else {
        &ids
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
      let should_remove = matches!(state.forwarded_ids, ForwardedIdSet::All)
        || (!info.has_fallback && info.is_empty());
      if should_remove {
        self.modules.remove(&module);
      }
      if !dependencies.is_empty() {
        activated.push((module, dependencies));
      }
      if let Some(fallback_ids) = fallback_ids {
        for target in fallback_targets {
          queue.push_back((target, fallback_ids.clone()));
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
