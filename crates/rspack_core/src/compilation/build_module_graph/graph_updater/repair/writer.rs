use std::{mem, sync::Arc};

use rustc_hash::{FxHashMap, FxHashSet};
use tokio::sync::oneshot;

use super::{TaskContext, add::ModuleBuild, build};
use crate::{
  BuildModuleGraphArtifact, DependencyId, DependencyRef, ExportsInfoArtifact, FactorizeInfo,
  ModuleGraph, ModuleIdentifier, ModuleRef, incremental_info::IncrementalInfo,
};

/// Keep one batch in flight and fill the next without blocking the scheduler.
/// The writer owns its tables across batches. Only a pair of buffers crosses
/// the thread boundary, never a lock per module or dependency.
#[derive(Debug)]
struct Writer<S, T> {
  pending: Vec<T>,
  ready: oneshot::Receiver<(Box<S>, Vec<T>)>,
  apply: fn(&mut S, T),
}

const BATCH_SIZE: usize = 128;

impl<S: Send + 'static, T: Send + 'static> Writer<S, T> {
  fn new(state: S, apply: fn(&mut S, T)) -> Self {
    let (tx, ready) = oneshot::channel();
    let _ = tx.send((Box::new(state), Vec::new()));
    Self {
      pending: Vec::new(),
      ready,
      apply,
    }
  }

  fn push(&mut self, item: T) {
    self.pending.push(item);
    if self.pending.len() < BATCH_SIZE {
      return;
    }
    let Ok((mut state, spare)) = self.ready.try_recv() else {
      return;
    };
    let mut batch = mem::replace(&mut self.pending, spare);
    let (tx, ready) = oneshot::channel();
    self.ready = ready;
    let apply = self.apply;
    rayon::spawn(move || {
      for item in batch.drain(..) {
        apply(&mut state, item);
      }
      let _ = tx.send((state, batch));
    });
  }

  async fn finish(self) -> Box<S> {
    let (mut state, _) = self
      .ready
      .await
      .expect("graph writer should return its state");
    for item in self.pending {
      (self.apply)(&mut state, item);
    }
    state
  }
}

pub(super) type LazyIds = Option<Arc<FxHashSet<DependencyId>>>;

#[derive(Debug)]
pub(super) enum GraphUpdate {
  Resolved {
    origin: Option<ModuleIdentifier>,
    target: ModuleIdentifier,
    claim: ModuleBuild,
    dependencies: Vec<DependencyRef>,
  },
  Unresolved(Vec<DependencyRef>),
  Activated(Vec<DependencyId>),
  Built(ModuleRef, LazyIds),
}

#[derive(Debug)]
struct GraphWriter {
  track_dependency_mutations: bool,
  graph: ModuleGraph,
  exports: ExportsInfoArtifact,
  affected: IncrementalInfo<DependencyId>,
}

impl GraphWriter {
  fn apply(&mut self, update: GraphUpdate) {
    match update {
      GraphUpdate::Resolved {
        origin,
        target,
        claim,
        dependencies,
      } => {
        if self.track_dependency_mutations {
          for dep in &dependencies {
            self.affected.mark_as_add(dep.id());
          }
        }
        claim.connect(
          &mut self.graph,
          &mut self.exports,
          target,
          origin,
          dependencies,
        );
      }
      GraphUpdate::Activated(ids) => {
        if self.track_dependency_mutations {
          for id in ids {
            self.affected.mark_as_add(&id);
          }
        }
      }
      GraphUpdate::Unresolved(dependencies) => {
        for dep in dependencies {
          if self.track_dependency_mutations {
            self.affected.mark_as_add(dep.id());
          }
          self.graph.add_dependency_ref(dep);
        }
      }
      GraphUpdate::Built(module, lazy) => {
        let ids = build::index_dependencies(&mut self.graph, &module);
        if self.track_dependency_mutations {
          for id in &ids {
            if lazy.as_ref().is_none_or(|lazy| !lazy.contains(id)) {
              self.affected.mark_as_add(id);
            }
          }
        }
        *self
          .graph
          .module_graph_module_by_identifier_mut(&module.identifier())
          .all_dependencies_mut() = ids;
      }
    }
  }
}

#[derive(Debug)]
enum IndexUpdate {
  Factorized(FactorizeInfo),
  Built(ModuleRef),
}

impl IndexUpdate {
  fn apply(artifact: &mut BuildModuleGraphArtifact, update: Self) {
    match update {
      Self::Factorized(info) => artifact.record_factorization(info),
      Self::Built(module) => build::record_module(artifact, &module),
    }
  }
}

/// On a fresh graph the registry decides build ownership. The scheduler
/// needs only built modules, lazy dependencies and resolved star reexports.
/// Both writers see the same order as the scheduler, even when an edge
/// arrives before the result that claimed its target.
#[derive(Debug)]
pub(super) struct FreshGraph {
  // Only deferred reexports can be requested again during this repair.
  deferred: FxHashMap<DependencyId, DependencyRef>,
  graph: Writer<GraphWriter, GraphUpdate>,
  index: Writer<BuildModuleGraphArtifact, IndexUpdate>,
}

impl FreshGraph {
  pub(super) fn start(ctx: &mut TaskContext) -> Self {
    let mut artifact = mem::replace(&mut ctx.artifact, BuildModuleGraphArtifact::new());
    mem::swap(
      &mut artifact.module_to_lazy_make,
      &mut ctx.artifact.module_to_lazy_make,
    );
    let mut graph = mem::take(&mut artifact.module_graph);
    graph.swap_scheduling_data(&mut ctx.artifact.module_graph);
    let writer = GraphWriter {
      track_dependency_mutations: ctx.track_dependency_mutations,
      graph,
      exports: mem::take(&mut ctx.exports_info_artifact),
      affected: mem::take(&mut artifact.affected_dependencies),
    };
    Self {
      deferred: Default::default(),
      graph: Writer::new(writer, GraphWriter::apply),
      index: Writer::new(artifact, IndexUpdate::apply),
    }
  }

  pub(super) fn defer(&mut self, dependency: &DependencyRef) {
    self.deferred.insert(*dependency.id(), dependency.clone());
  }

  pub(super) fn activate(&mut self, ids: Vec<DependencyId>) -> Vec<DependencyRef> {
    let dependencies = ids
      .iter()
      .map(|id| {
        self
          .deferred
          .remove(id)
          .expect("activated dependency must be deferred")
      })
      .collect();
    self.graph.push(GraphUpdate::Activated(ids));
    dependencies
  }

  pub(super) fn update_graph(&mut self, update: GraphUpdate) {
    self.graph.push(update);
  }

  pub(super) fn record_factorization(&mut self, info: FactorizeInfo) {
    self.index.push(IndexUpdate::Factorized(info));
  }

  pub(super) fn record_module(&mut self, module: &ModuleRef, lazy: LazyIds) {
    self.graph.push(GraphUpdate::Built(module.clone(), lazy));
    self.index.push(IndexUpdate::Built(module.clone()));
  }

  pub(super) async fn finish(self, ctx: &mut TaskContext) {
    let (graph, index) = tokio::join!(self.graph.finish(), self.index.finish());
    let GraphWriter {
      mut graph,
      exports,
      affected,
      ..
    } = *graph;
    graph.swap_scheduling_data(&mut ctx.artifact.module_graph);
    let mut artifact = *index;
    ctx.artifact.module_to_lazy_make.clear_star_edges();
    artifact.module_to_lazy_make = mem::take(&mut ctx.artifact.module_to_lazy_make);
    artifact.module_graph = graph;
    artifact.affected_dependencies = affected;
    ctx.artifact = artifact;
    ctx.exports_info_artifact = exports;
  }
}
