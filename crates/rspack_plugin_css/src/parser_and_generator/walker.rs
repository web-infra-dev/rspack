use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  Chunk, ChunkGroupUkey, Compilation, CssLayer, DependenciesBlock, Dependency, DependencyId,
  DependencyType, Module, ModuleGraph, ModuleIdentifier, ModuleType, sort_by_source_order,
};
use rspack_error::Result;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use smol_str::SmolStr;

use crate::{
  css_exports::{find_css_export_target, resolve_imported_local_ident},
  dependency::{
    CssExportKind, CssIcssExportDependency, CssIcssImportDependency, CssImportDependency,
  },
  utils::css_module_base_identifier,
};

#[derive(Default, Clone, Copy)]
pub(super) struct CssExportRequirements {
  pub css: bool,
  pub js: bool,
}

pub(super) enum CssImportVisit<S> {
  /// Do not recurse into the imported module's dependencies.
  Skip,
  /// Recurse into the imported module's dependencies in the current dedup scope
  /// (or a fresh isolated scope when the edge opens an anonymous `@layer`).
  Enter(S),
  /// Recurse inside a conditionally executed runtime guard so dedup applies
  /// within the guarded subtree and against outer scopes without leaking into
  /// later unguarded siblings.
  EnterGuarded(S),
}

struct VisitedImportScope {
  visited: IdentifierSet,
  isolated: bool,
}

pub(super) struct CssModuleGraphWalker<'g> {
  compilation: &'g Compilation,
  active_exports: HashSet<DependencyId>,
  active_imports: IdentifierSet,
  visited_import_scopes: Vec<VisitedImportScope>,
  skipped_import_cycles: Option<IdentifierMap<IdentifierSet>>,
}

impl<'g> CssModuleGraphWalker<'g> {
  pub(super) fn new(compilation: &'g Compilation) -> Self {
    Self {
      compilation,
      active_exports: Default::default(),
      active_imports: Default::default(),
      visited_import_scopes: vec![VisitedImportScope {
        visited: IdentifierSet::default(),
        isolated: true,
      }],
      skipped_import_cycles: None,
    }
  }

  fn is_import_visited(&self, id: &ModuleIdentifier) -> bool {
    for scope in self.visited_import_scopes.iter().rev() {
      if scope.visited.contains(id) {
        return true;
      }
      if scope.isolated {
        break;
      }
    }
    false
  }

  fn mark_import_visited(&mut self, id: ModuleIdentifier) {
    self
      .visited_import_scopes
      .last_mut()
      .expect("walker should always have a root import scope")
      .visited
      .insert(id);
  }

  fn push_import_scope(&mut self, isolated: bool) {
    self.visited_import_scopes.push(VisitedImportScope {
      visited: IdentifierSet::default(),
      isolated,
    });
  }

  fn pop_import_scope(&mut self) {
    self.visited_import_scopes.pop();
  }

  /// Precomputes `@import` edges that are cycles on every path from
  /// `root_module` so `walk_css_imports` skips them automatically.
  pub(super) fn with_import_cycles(mut self, root_module: &dyn Module) -> Self {
    self.skipped_import_cycles = self.collect_import_cycles(root_module);
    self
  }

  fn is_skipped_import_cycle(&self, parent: &ModuleIdentifier, target: &ModuleIdentifier) -> bool {
    self.skipped_import_cycles.as_ref().is_some_and(|cycles| {
      cycles
        .get(parent)
        .is_some_and(|targets| targets.contains(target))
    })
  }

  fn collect_import_cycles(
    &self,
    root_module: &dyn Module,
  ) -> Option<IdentifierMap<IdentifierSet>> {
    let mg = self.compilation.get_module_graph();
    let root_id = root_module.identifier();
    let mut bases: IdentifierMap<SmolStr> = IdentifierMap::default();
    let mut imports: IdentifierMap<IdentifierSet> = IdentifierMap::default();
    let mut queue: Vec<&dyn Module> = vec![root_module];
    let mut queued: IdentifierSet = IdentifierSet::default();
    queued.insert(root_id);

    let mut i = 0;
    while i < queue.len() {
      let current = queue[i];
      i += 1;
      let current_id = current.identifier();
      bases.insert(current_id, css_module_base_identifier(current));
      let mut targets = IdentifierSet::default();
      for target in css_import_outgoing_targets(mg, current) {
        let target_id = target.identifier();
        targets.insert(target_id);
        if queued.insert(target_id) {
          queue.push(target);
        }
      }
      imports.insert(current_id, targets);
    }

    let mut base_imports: HashMap<SmolStr, HashSet<SmolStr>> = HashMap::default();
    for (&current_id, targets) in &imports {
      let Some(base) = bases.get(&current_id) else {
        continue;
      };
      let set = base_imports.entry(base.clone()).or_default();
      for target_id in targets {
        if let Some(target_base) = bases.get(target_id) {
          set.insert(target_base.clone());
        }
      }
    }

    let root_base = bases.get(&root_id)?;
    if !has_base_cycle(root_base.as_str(), &base_imports) {
      return None;
    }

    let ImportCyclesResult { cycles, .. } = get_import_cycles(&[root_id], &imports, &bases, true);
    (!cycles.is_empty()).then_some(cycles)
  }

  pub(super) fn visit_css_export_dependency<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    id: DependencyId,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
  ) -> Result<S::ExportValue> {
    self.visit_css_export_dependency_inner(sink, id, requirements, follow_self_imports, None)
  }

  fn visit_css_export_dependency_inner<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    id: DependencyId,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
    suppress_import: Option<DependencyId>,
  ) -> Result<S::ExportValue> {
    if self.active_exports.contains(&id) || !sink.should_visit_export(id) {
      return Ok(S::ExportValue::default());
    }
    self.active_exports.insert(id);
    let dependency = self.compilation.get_module_graph().dependency_by_id(&id);
    let result = if let Some(import) = dependency.downcast_ref::<CssIcssImportDependency>() {
      self.visit_icss_import(sink, import, requirements, follow_self_imports)
    } else if let Some(export) = dependency.downcast_ref::<CssIcssExportDependency>() {
      visit_definition(
        self,
        sink,
        export,
        requirements,
        follow_self_imports,
        suppress_import,
      )
    } else {
      Ok(S::ExportValue::default())
    };
    self.active_exports.remove(&id);
    result
  }

  fn visit_icss_import<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    import: &'g CssIcssImportDependency,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
  ) -> Result<S::ExportValue> {
    let Some(module) = find_css_export_target(self.compilation, import.id()) else {
      return Ok(S::ExportValue::default());
    };
    if sink.visit_module(module) {
      self.walk_css_imports(sink, module, true)?;
    }
    sink.visit_icss_import(self, import, module, requirements, follow_self_imports)
  }

  fn find_css_import(
    &self,
    id: &DependencyId,
  ) -> Option<(&'g CssImportDependency, &'g dyn Module)> {
    let graph = self.compilation.get_module_graph();
    let dependency = graph
      .dependency_by_id(id)
      .downcast_ref::<CssImportDependency>()?;
    let module = graph.get_module_by_dependency_id(id)?;
    Some((dependency, module.as_ref()))
  }

  fn css_import_parent(&self, dependency: &CssImportDependency) -> Option<&'g dyn Module> {
    let graph = self.compilation.get_module_graph();
    let id = graph.get_parent_module(dependency.id())?;
    graph.module_by_identifier(id).map(AsRef::as_ref)
  }

  pub(super) fn is_css_import_inlined_style(
    &self,
    dependency: &CssImportDependency,
    module: &dyn Module,
  ) -> bool {
    let parent_has_conditions = self.css_import_parent(dependency).is_some_and(|parent| {
      parent
        .build_info()
        .css
        .as_deref()
        .is_some_and(|css| css.has_render_conditions())
    });
    parent_has_conditions
      || dependency.render_conditions().next().is_some()
      || crate::utils::css_module_export_type(module) != Some(rspack_core::CssExportType::Style)
  }

  pub(super) fn is_active_import(&self, identifier: &ModuleIdentifier) -> bool {
    self.active_imports.contains(identifier)
  }

  pub(super) fn in_guarded_import_scope(&self) -> bool {
    self
      .visited_import_scopes
      .iter()
      .any(|scope| !scope.isolated)
  }

  /// Visit source imports in source order (respecting topological `composes`
  /// order when present). The walker handles cycle skipping and scoped import
  /// deduplication (isolating anonymous `@layer` subtrees and scoping
  /// runtime-guarded subtrees), while the sink decides whether each import is
  /// skipped, entered, or entered under a runtime guard.
  pub(super) fn walk_css_imports<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    module: &dyn Module,
    include_import_sources: bool,
  ) -> Result<()> {
    let root = module.identifier();
    if !self.active_imports.insert(root) {
      return Ok(());
    }
    self.mark_import_visited(root);
    let result = self.walk_css_import_dependencies(sink, module, include_import_sources);
    self.active_imports.remove(&root);
    result
  }

  /// Walk a module's imports in a fresh isolated dedup scope so traverse-only
  /// visits (e.g. collecting transitive `exportType: "style"` requires via
  /// ICSS imports) do not suppress later embedding of the same modules.
  pub(super) fn walk_css_imports_in_isolated_scope<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    module: &dyn Module,
    include_import_sources: bool,
  ) -> Result<()> {
    self.push_import_scope(true);
    let result = self.walk_css_imports(sink, module, include_import_sources);
    self.pop_import_scope();
    result
  }

  fn walk_entered_import<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    dependency: &'g CssImportDependency,
    module: &'g dyn Module,
    state: S::State,
    guarded: bool,
    anonymous_layer: bool,
  ) -> Result<()> {
    if guarded {
      self.push_import_scope(false);
      if !anonymous_layer {
        self.mark_import_visited(module.identifier());
      }
    }
    if anonymous_layer {
      self.push_import_scope(true);
      self.mark_import_visited(module.identifier());
    }
    let result = self.walk_css_import_dependencies(sink, module, true);
    if anonymous_layer {
      self.pop_import_scope();
    }
    if guarded {
      self.pop_import_scope();
    }
    result?;
    sink.leave_import(dependency, module, state)
  }

  fn walk_css_import_dependencies<S: CssModuleGraphSink<'g>>(
    &mut self,
    sink: &mut S,
    module: &dyn Module,
    include_import_sources: bool,
  ) -> Result<()> {
    let parent_id = module.identifier();
    let dependencies = sort_by_source_order(
      module
        .get_dependencies()
        .iter()
        .filter(|dependency| {
          matches!(
            dependency.dependency_type(),
            DependencyType::CssImport | DependencyType::CssIcssImport | DependencyType::CssUrl
          )
        })
        .map(|dependency| (dependency.source_order(), dependency.as_ref())),
    );
    for dependency in dependencies {
      match dependency.dependency_type() {
        DependencyType::CssIcssImport => {
          self.visit_css_export_dependency(
            sink,
            *dependency.id(),
            CssExportRequirements::default(),
            true,
          )?;
        }
        DependencyType::CssUrl => {
          if let Some(module) = self
            .compilation
            .get_module_graph()
            .get_module_by_dependency_id(dependency.id())
          {
            sink.visit_module(module.as_ref());
          }
        }
        DependencyType::CssImport => {
          let Some((dependency, module)) = self.find_css_import(dependency.id()) else {
            continue;
          };
          let identifier = module.identifier();
          // Each anonymous `@import ... layer;` opens a fresh cascade layer, so
          // repeated occurrences in the same parent must not be deduplicated
          // against earlier siblings; `active_imports` still breaks cycles.
          let anonymous_layer = dependency.render_condition().layer == Some(CssLayer::Anonymous);
          if self.is_skipped_import_cycle(&parent_id, &identifier)
            || (!anonymous_layer && self.is_import_visited(&identifier))
            || !self.active_imports.insert(identifier)
          {
            continue;
          }
          let result = match sink.enter_import(self, dependency, module, include_import_sources) {
            Ok(CssImportVisit::Skip) => {
              if !anonymous_layer {
                self.mark_import_visited(identifier);
              }
              Ok(())
            }
            Ok(CssImportVisit::Enter(state)) => {
              if !anonymous_layer {
                self.mark_import_visited(identifier);
              }
              self.walk_entered_import(sink, dependency, module, state, false, anonymous_layer)
            }
            Ok(CssImportVisit::EnterGuarded(state)) => {
              self.walk_entered_import(sink, dependency, module, state, true, anonymous_layer)
            }
            Err(err) => Err(err),
          };
          self.active_imports.remove(&identifier);
          result?;
        }
        _ => {}
      }
    }
    Ok(())
  }
}

pub(super) trait CssModuleGraphSink<'g>: Send {
  type ExportValue: Default + Send;
  type State: Send;

  /// Visit a dependency target. Return whether to follow an ICSS target's imports.
  fn visit_module(&mut self, _module: &dyn Module) -> bool {
    false
  }

  fn should_visit_export(&mut self, _id: DependencyId) -> bool {
    true
  }
  fn reference(&mut self, _from: DependencyId, _to: DependencyId) {}
  fn compose(&mut self, _from: DependencyId, _to: DependencyId) {}
  fn local(
    &mut self,
    _export: &'g CssIcssExportDependency,
    _requirements: CssExportRequirements,
  ) -> Self::ExportValue {
    Self::ExportValue::default()
  }
  fn append_literal(
    &self,
    _value: &mut Self::ExportValue,
    _text: &'g str,
    _requirements: CssExportRequirements,
  ) {
  }
  fn append_reference(&self, _value: &mut Self::ExportValue, _reference: Self::ExportValue) {}
  fn append_compose(&self, _value: &mut Self::ExportValue, _compose: Self::ExportValue) {}
  fn visit_icss_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    _import: &'g CssIcssImportDependency,
    _module: &'g dyn Module,
    _requirements: CssExportRequirements,
    _follow_self_imports: bool,
  ) -> Result<Self::ExportValue> {
    Ok(Self::ExportValue::default())
  }

  fn enter_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    _dependency: &'g CssImportDependency,
    _module: &'g dyn Module,
    _include_import_sources: bool,
  ) -> Result<CssImportVisit<Self::State>> {
    Ok(CssImportVisit::Skip)
  }
  fn leave_import(
    &mut self,
    _dependency: &'g CssImportDependency,
    _module: &'g dyn Module,
    _state: Self::State,
  ) -> Result<()> {
    Ok(())
  }
}

fn visit_definition<'g, S: CssModuleGraphSink<'g>>(
  walker: &mut CssModuleGraphWalker<'g>,
  sink: &mut S,
  export: &'g CssIcssExportDependency,
  requirements: CssExportRequirements,
  follow_self_imports: bool,
  suppress_import: Option<DependencyId>,
) -> Result<S::ExportValue> {
  let mut resolved = match export.kind {
    CssExportKind::LocalIdent | CssExportKind::LocalDashedIdent => sink.local(export, requirements),
    CssExportKind::ImportedSelector { import } => {
      if resolve_imported_local_ident(walker.compilation, import).is_some() {
        if suppress_import == Some(import) {
          S::ExportValue::default()
        } else {
          walker.visit_css_export_dependency(sink, import, requirements, follow_self_imports)?
        }
      } else {
        sink.local(export, requirements)
      }
    }
    CssExportKind::ImportedSelectorCompose { import } => {
      let mut resolved = S::ExportValue::default();
      if resolve_imported_local_ident(walker.compilation, import).is_some() {
        for id in &export.composes {
          sink.compose(*export.id(), *id);
          let value =
            walker.visit_css_export_dependency(sink, *id, requirements, follow_self_imports)?;
          sink.append_compose(&mut resolved, value);
        }
      } else {
        for reference in &export.references {
          sink.reference(*export.id(), reference.dependency_id);
          let value = walker.visit_css_export_dependency(
            sink,
            reference.dependency_id,
            requirements,
            follow_self_imports,
          )?;
          sink.append_reference(&mut resolved, value);
        }
      }
      return Ok(resolved);
    }
    CssExportKind::Value | CssExportKind::ImportedSelectorExport { .. } => {
      let mut resolved = S::ExportValue::default();
      let mut cursor = 0;
      for reference in &export.references {
        sink.reference(*export.id(), reference.dependency_id);
        let text = &export.value[cursor..reference.range.start as usize];
        if (requirements.css || requirements.js) && !text.is_empty() {
          sink.append_literal(&mut resolved, text, requirements);
        }
        let value = walker.visit_css_export_dependency(
          sink,
          reference.dependency_id,
          requirements,
          follow_self_imports,
        )?;
        sink.append_reference(&mut resolved, value);
        cursor = reference.range.end as usize;
      }
      let tail = &export.value[cursor..];
      if (requirements.css || requirements.js) && (!tail.is_empty() || export.references.is_empty())
      {
        sink.append_literal(&mut resolved, tail, requirements);
      }
      resolved
    }
  };
  let compose_suppress = match export.kind {
    CssExportKind::ImportedSelectorExport { import } => Some(import),
    _ => None,
  };
  for id in &export.composes {
    sink.compose(*export.id(), *id);
    let value = walker.visit_css_export_dependency_inner(
      sink,
      *id,
      requirements,
      follow_self_imports,
      compose_suppress,
    )?;
    sink.append_compose(&mut resolved, value);
  }
  Ok(resolved)
}

fn is_css_module_type(module: &dyn Module) -> bool {
  matches!(
    module.module_type(),
    ModuleType::Css | ModuleType::CssAuto | ModuleType::CssModule | ModuleType::CssGlobal
  )
}

fn has_render_conditions(module: &dyn Module) -> bool {
  module
    .build_info()
    .css
    .as_deref()
    .is_some_and(|css| css.has_render_conditions())
}

fn css_import_outgoing_targets<'g>(
  mg: &'g ModuleGraph,
  module: &'g dyn Module,
) -> impl Iterator<Item = &'g dyn Module> {
  module.get_dependency_ids().filter_map(move |dep_id| {
    let dep = mg.dependency_by_id(dep_id);
    if dep.dependency_type() != &DependencyType::CssImport {
      return None;
    }
    let target = mg.get_module_by_dependency_id(dep_id)?.as_ref();
    is_css_module_type(target).then_some(target)
  })
}

fn css_import_incoming_origins<'g>(
  mg: &'g ModuleGraph,
  module_id: &ModuleIdentifier,
) -> impl Iterator<Item = &'g dyn Module> {
  mg.get_incoming_connections(module_id)
    .filter_map(move |conn| {
      let origin_id = conn.original_module_identifier?;
      let dep = mg.dependency_by_id(&conn.dependency_id);
      if dep.dependency_type() != &DependencyType::CssImport {
        return None;
      }
      let origin = mg.module_by_identifier(&origin_id)?.as_ref();
      is_css_module_type(origin).then_some(origin)
    })
}

fn has_base_cycle(root: &str, edges: &HashMap<SmolStr, HashSet<SmolStr>>) -> bool {
  let mut done: HashSet<&str> = HashSet::default();
  let mut path: HashSet<&str> = HashSet::default();
  let mut stack: Vec<(&str, Vec<&str>, usize)> = Vec::new();

  path.insert(root);
  let root_neighbors = edges
    .get(root)
    .map_or_default(|targets| targets.iter().map(SmolStr::as_str).collect());
  stack.push((root, root_neighbors, 0));

  while let Some((node, neighbors, idx)) = stack.last_mut() {
    let node = *node;
    if *idx >= neighbors.len() {
      stack.pop();
      path.remove(node);
      done.insert(node);
      continue;
    }
    let target = neighbors[*idx];
    *idx += 1;
    if path.contains(target) {
      return true;
    }
    if done.contains(target) {
      continue;
    }
    path.insert(target);
    let next_neighbors = edges
      .get(target)
      .map_or_default(|targets| targets.iter().map(SmolStr::as_str).collect());
    stack.push((target, next_neighbors, 0));
  }
  false
}

struct ImportCyclesResult {
  cycles: IdentifierMap<IdentifierSet>,
  all: IdentifierSet,
  reached: IdentifierSet,
}

/// Finds `@import` edges that are cycles on every path from `roots` to their
/// importer: those a browser skips because every such path already passes
/// through a copy of the imported stylesheet.
fn get_import_cycles(
  roots: &[ModuleIdentifier],
  imports: &IdentifierMap<IdentifierSet>,
  bases: &IdentifierMap<SmolStr>,
  every_import: bool,
) -> ImportCyclesResult {
  let mut copies: HashMap<&str, usize> = HashMap::default();
  for base in bases.values() {
    *copies.entry(base.as_str()).or_insert(0) += 1;
  }

  let mut cycles: IdentifierMap<IdentifierSet> = IdentifierMap::default();

  let reach = |avoided: Option<&str>, cycles: &IdentifierMap<IdentifierSet>| -> IdentifierSet {
    let mut reached = IdentifierSet::default();
    let mut queue = Vec::with_capacity(roots.len());
    for &root in roots {
      if avoided.is_none_or(|avoided| bases.get(&root).map(SmolStr::as_str) != Some(avoided))
        && reached.insert(root)
      {
        queue.push(root);
      }
    }
    let mut i = 0;
    while i < queue.len() {
      let module = queue[i];
      i += 1;
      let Some(targets) = imports.get(&module) else {
        continue;
      };
      let skipped = cycles.get(&module);
      for &target in targets {
        if skipped.is_some_and(|skipped| skipped.contains(&target)) {
          continue;
        }
        if avoided.is_some_and(|avoided| bases.get(&target).map(SmolStr::as_str) == Some(avoided)) {
          continue;
        }
        if reached.insert(target) {
          queue.push(target);
        }
      }
    }
    reached
  };

  let all = reach(None, &cycles);
  let root_set: IdentifierSet = roots.iter().copied().collect();

  // Skipping one cycle can make another path to an importer go away, so
  // repeat until no more imports are found to be cycles.
  let mut changed = true;
  while changed {
    changed = false;
    let mut by_base: HashMap<&str, Vec<(ModuleIdentifier, ModuleIdentifier)>> = HashMap::default();
    for (&origin, targets) in imports {
      if !all.contains(&origin) {
        continue;
      }
      let skipped = cycles.get(&origin);
      let origin_is_root = root_set.contains(&origin);
      let origin_base = bases.get(&origin).map(SmolStr::as_str);
      for &target in targets {
        let Some(base) = bases.get(&target).map(SmolStr::as_str) else {
          continue;
        };
        // Only an import of a stylesheet with another copy here can be a cycle
        // that changes which stylesheets are reached.
        if !every_import && copies.get(base).copied().unwrap_or(0) < 2 {
          continue;
        }
        if skipped.is_some_and(|skipped| skipped.contains(&target)) {
          continue;
        }
        // A path starts at a root, so its import of another base is no cycle.
        if origin_is_root && origin_base != Some(base) {
          continue;
        }
        by_base.entry(base).or_default().push((origin, target));
      }
    }
    // One reached set at a time, so they are not all held at once.
    for (base, edges) in by_base {
      let reached = reach(Some(base), &cycles);
      for (origin, target) in edges {
        if reached.contains(&origin) {
          continue;
        }
        cycles.entry(origin).or_default().insert(target);
        changed = true;
      }
    }
  }

  let reached = if cycles.is_empty() {
    all.clone()
  } else {
    reach(None, &cycles)
  };
  ImportCyclesResult {
    cycles,
    all,
    reached,
  }
}

/// Returns the modules of a chunk reached only through `@import` edges that are
/// cycles on every path to them in the chunk.
pub(crate) fn get_chunk_css_modules_only_in_cycles(
  chunk: &Chunk,
  compilation: &Compilation,
  modules: &[&dyn Module],
) -> Option<IdentifierSet> {
  let mut bases: IdentifierMap<SmolStr> = IdentifierMap::default();
  let mut copies: HashMap<SmolStr, usize> = HashMap::default();
  let mut has_copies = false;

  for module in modules {
    if !is_css_module_type(*module) {
      continue;
    }
    let base = css_module_base_identifier(*module);
    let count = copies.entry(base.clone()).or_insert(0);
    *count += 1;
    if *count > 1 {
      has_copies = true;
    }
    bases.insert(module.identifier(), base);
  }

  if !has_copies {
    return None;
  }

  let mg = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
  let chunk_group_by_ukey = &compilation.build_chunk_graph_artifact.chunk_group_by_ukey;
  let module_graph_cache = &compilation.module_graph_cache_artifact;
  let side_effects_state = &compilation
    .build_module_graph_artifact
    .side_effects_state_artifact;
  let exports_info = &compilation.exports_info_artifact;

  let mut reachable_groups: Option<HashSet<ChunkGroupUkey>> = None;
  let mut is_path_from_outside = |origin_id: ModuleIdentifier| -> bool {
    let groups = reachable_groups.get_or_insert_with(|| {
      let mut set: HashSet<ChunkGroupUkey> = HashSet::default();
      let mut queue: Vec<ChunkGroupUkey> = Vec::new();
      for &group_ukey in chunk.groups() {
        if set.insert(group_ukey) {
          queue.push(group_ukey);
        }
      }
      let mut i = 0;
      while i < queue.len() {
        let group_ukey = queue[i];
        i += 1;
        let group = chunk_group_by_ukey.expect_get(&group_ukey);
        for &child in group.children_iterable() {
          if set.insert(child) {
            queue.push(child);
          }
        }
      }
      set
    });
    chunk_graph
      .try_get_module_chunks(&origin_id)
      .is_some_and(|origin_chunks| {
        origin_chunks.iter().any(|origin_chunk_ukey| {
          chunk_by_ukey
            .expect_get(origin_chunk_ukey)
            .groups()
            .iter()
            .any(|group| groups.contains(group))
        })
      })
  };

  let mut roots: Vec<ModuleIdentifier> = Vec::new();
  let mut imports: IdentifierMap<IdentifierSet> = IdentifierMap::default();
  for module in modules {
    let module_id = module.identifier();
    if !bases.contains_key(&module_id) {
      continue;
    }
    let mut is_root = false;
    for conn in mg.get_incoming_connections(&module_id) {
      if !conn.is_target_active(
        mg,
        Some(chunk.runtime()),
        module_graph_cache,
        side_effects_state,
        exports_info,
      ) {
        continue;
      }
      let dep = mg.dependency_by_id(&conn.dependency_id);
      if conn.original_module_identifier.is_none()
        || dep.dependency_type() != &DependencyType::CssImport
      {
        is_root = true;
      } else if let Some(origin_id) = conn.original_module_identifier {
        if bases.contains_key(&origin_id) {
          imports.entry(origin_id).or_default().insert(module_id);
        } else if !is_root && is_path_from_outside(origin_id) {
          is_root = true;
        }
      }
    }
    if is_root {
      roots.push(module_id);
    }
  }

  let ImportCyclesResult {
    cycles,
    all,
    reached,
  } = get_import_cycles(&roots, &imports, &bases, false);
  if cycles.is_empty() {
    return None;
  }

  let left: IdentifierSet = all
    .into_iter()
    .filter(|module_id| !reached.contains(module_id))
    .collect();
  (!left.is_empty()).then_some(left)
}

/// Returns the other copies of `imported` that lie on some CSS `@import` path
/// into `importer`: an import of a conditional copy is a cycle on paths passing
/// through any of those copies, which `exportType: "style"` checks at runtime.
pub(super) fn get_copies_on_paths(
  importer: &dyn Module,
  imported: &dyn Module,
  mg: &ModuleGraph,
) -> Vec<ModuleIdentifier> {
  if !has_render_conditions(imported) || !is_css_module_type(imported) {
    return Vec::new();
  }
  let base = css_module_base_identifier(imported);
  let imported_id = imported.identifier();
  let mut copies: Vec<ModuleIdentifier> = Vec::new();
  let mut visited: IdentifierSet = IdentifierSet::default();
  let importer_id = importer.identifier();
  visited.insert(importer_id);
  let mut queue: Vec<ModuleIdentifier> = vec![importer_id];

  let mut i = 0;
  while i < queue.len() {
    let current = queue[i];
    i += 1;
    for origin in css_import_incoming_origins(mg, &current) {
      let origin_id = origin.identifier();
      if !visited.insert(origin_id) {
        continue;
      }
      if css_module_base_identifier(origin) == base {
        if origin_id != imported_id {
          copies.push(origin_id);
        }
      } else {
        queue.push(origin_id);
      }
    }
  }
  copies.sort_unstable();
  copies
}

/// Returns whether a `style` runtime cycle check reads or guards `module`
/// (either as a checked conditional copy or as an ancestor copy on a path into
/// such a check). Those modules must stay out of concatenation so
/// `__webpack_require__.c[id]` remains observable at runtime.
pub(super) fn is_in_runtime_cycle_check(module: &dyn Module, mg: &ModuleGraph) -> bool {
  if !is_css_module_type(module) {
    return false;
  }
  let module_id = module.identifier();
  for origin in css_import_incoming_origins(mg, &module_id) {
    if !get_copies_on_paths(origin, module, mg).is_empty() {
      return true;
    }
  }

  let base = css_module_base_identifier(module);
  let mut visited: IdentifierSet = IdentifierSet::default();
  visited.insert(module_id);
  let mut queue: Vec<ModuleIdentifier> = vec![module_id];

  let mut i = 0;
  while i < queue.len() {
    let current = queue[i];
    i += 1;
    let Some(current_module) = mg.module_by_identifier(&current) else {
      continue;
    };
    for target in css_import_outgoing_targets(mg, current_module.as_ref()) {
      let target_id = target.identifier();
      if !visited.insert(target_id) {
        continue;
      }
      if css_module_base_identifier(target) != base {
        queue.push(target_id);
      } else if has_render_conditions(target) {
        return true;
      }
    }
  }
  false
}
