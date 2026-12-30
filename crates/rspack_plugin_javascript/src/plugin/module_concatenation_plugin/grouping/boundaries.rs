//! A public module has one replacement in ModuleGraph. All exposed copies
//! must agree on its members, even when private copies have different owners.

use rspack_core::Compilation;
use rustc_hash::FxHashMap;

use super::{
  Candidates, RuntimeScopes, Vertex, VertexList,
  ownership::{self, UNASSIGNED},
};

pub(super) struct Groups {
  pub owners: Vec<Vertex>,
  pub members: FxHashMap<Vertex, VertexList>,
}

impl Groups {
  pub fn resolve(
    compilation: &Compilation,
    candidates: &Candidates,
    scopes: &RuntimeScopes,
    importers: &[VertexList],
  ) -> Self {
    let can_host = |vertex| candidates.modules[scopes.module(vertex) as usize].can_be_root;
    let owners = ownership::assign_owners(importers, &can_host);
    let mut members = FxHashMap::<Vertex, VertexList>::default();
    for (vertex, &owner) in (0..).zip(&owners) {
      if vertex != owner {
        members.entry(owner).or_default().push(vertex);
      }
    }
    let mut groups = Self { owners, members };
    if scopes.partitions.is_empty() && candidates.empty_star_exports.is_empty() {
      return groups;
    }
    // Each pass permanently pins at least one previously private vertex.
    loop {
      let mut boundaries = Vec::new();
      groups.check_star_exports(compilation, candidates, scopes, importers, &mut boundaries);
      groups.check_public_copies(scopes, importers, &mut boundaries);
      if boundaries.is_empty() {
        return groups;
      }
      groups.split_at(boundaries, importers, &can_host);
    }
  }

  fn check_public_copies(
    &self,
    scopes: &RuntimeScopes,
    importers: &[VertexList],
    boundaries: &mut Vec<Vertex>,
  ) {
    for partition in &scopes.partitions {
      let root = partition.module();
      let exposed = || {
        partition
          .public_scopes(&self.owners)
          .map(|scope| scope.vertex)
      };
      let copies = exposed().count();
      if copies < 2 {
        continue;
      }
      let members = || {
        exposed()
          .filter_map(|vertex| self.members.get(&vertex))
          .flatten()
          .copied()
      };
      let mut counts = FxHashMap::<u32, usize>::default();
      for member in members() {
        *counts.entry(scopes.module(member)).or_default() += 1;
      }
      let common = |vertex| {
        let module = scopes.module(vertex);
        module == root || counts.get(&module) == Some(&copies)
      };
      // Pin only the first edge leaving the common prefix. Its descendants
      // can still form their own group, including private cycles.
      for member in members() {
        if !common(member)
          && importers[member as usize]
            .iter()
            .any(|&parent| common(parent))
        {
          boundaries.push(member);
        }
      }
    }
  }

  // An empty CommonJS reexport can lose its wrapper only if the exporting
  // module and target end up in the same factory.
  fn check_star_exports(
    &self,
    compilation: &Compilation,
    candidates: &Candidates,
    scopes: &RuntimeScopes,
    importers: &[VertexList],
    boundaries: &mut Vec<Vertex>,
  ) {
    let graph = compilation.get_module_graph();
    for dep in &candidates.empty_star_exports {
      let Some(&origin) = graph
        .get_parent_module(dep)
        .and_then(|id| candidates.index.get(id))
      else {
        continue;
      };
      let target = graph
        .module_identifier_by_dependency_id(dep)
        .and_then(|id| candidates.index.get(id));
      let mut check = |vertex: Vertex| {
        let owner = self.owners[vertex as usize];
        let Some(members) = self.members.get(&owner) else {
          return;
        };
        if target.is_some_and(|&module| {
          // A single copy has one owner. Only split targets need a membership scan.
          if scopes.partition(module).is_none() {
            return self.owners[module as usize] == owner;
          }
          scopes.module(owner) == module
            || members
              .iter()
              .any(|&member| scopes.module(member) == module)
        }) {
          return;
        }
        if owner == vertex {
          boundaries.extend(
            members
              .iter()
              .copied()
              .filter(|&member| importers[member as usize].contains(&vertex)),
          );
        } else {
          boundaries.push(vertex);
        }
      };
      if let Some(partition) = scopes.partition(origin) {
        for scope in &partition.scopes {
          check(scope.vertex);
        }
      } else {
        check(origin);
      }
    }
  }

  fn split_at(
    &mut self,
    boundaries: Vec<Vertex>,
    importers: &[VertexList],
    can_host: &dyn Fn(Vertex) -> bool,
  ) {
    // Remove whole affected groups before clearing owners. Several boundaries
    // may belong to the same group.
    let mut affected = Vec::new();
    for &vertex in &boundaries {
      if let Some(members) = self.members.remove(&self.owners[vertex as usize]) {
        affected.extend(members);
      }
    }
    for &member in &affected {
      self.owners[member as usize] = UNASSIGNED;
    }
    for root in boundaries {
      self.owners[root as usize] = root;
    }
    ownership::resolve_owners(importers, &mut self.owners, can_host);
    for vertex in affected {
      let owner = self.owners[vertex as usize];
      if owner != vertex {
        self.members.entry(owner).or_default().push(vertex);
      }
    }
  }
}
