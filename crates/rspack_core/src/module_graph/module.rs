use std::{borrow::Cow, sync::Arc};

use rspack_cacheable::{cacheable, with::Unsupported};
use rustc_hash::FxHashSet;

use crate::{
  Compilation, DependencyId, ModuleGraph, ModuleGraphConnectionId, ModuleIdentifier, ModuleIssuer,
};

/// A compilation-specific diagnostic produced during seal, outside the module build cache.
pub trait OptimizationBailoutReason: std::fmt::Debug + Send + Sync {
  fn message(
    &self,
    module: ModuleIdentifier,
    graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> String;
}

#[cacheable]
#[derive(Debug, Clone)]
pub enum OptimizationBailoutItem {
  Message(String),
  SideEffects {
    node_type: String,
    loc: String,
    short_id: Box<str>,
  },
  Deferred {
    module: ModuleIdentifier,
    #[cacheable(with=Unsupported)]
    reason: Arc<dyn OptimizationBailoutReason>,
  },
}

impl OptimizationBailoutItem {
  pub fn message(&self, graph: &ModuleGraph, compilation: &Compilation) -> Cow<'_, str> {
    match self {
      Self::Message(message) => Cow::Borrowed(message),
      Self::Deferred { module, reason } => Cow::Owned(reason.message(*module, graph, compilation)),
      Self::SideEffects {
        node_type,
        loc,
        short_id,
      } => Cow::Owned(format!(
        "{node_type} with side_effects in source code at {short_id}:{loc}"
      )),
    }
  }
}

#[derive(Debug, Clone)]
pub struct ModuleGraphModule {
  // edges from module to module
  outgoing_connections: FxHashSet<ModuleGraphConnectionId>,
  incoming_connections: FxHashSet<ModuleGraphConnectionId>,

  issuer: ModuleIssuer,

  // pub exec_order: usize,
  pub module_identifier: ModuleIdentifier,
  // an quick way to get a module's all dependencies (including its blocks' dependencies)
  // and it is ordered by dependency creation order
  all_dependencies: Vec<DependencyId>,
  pub(crate) pre_order_index: Option<u32>,
  pub post_order_index: Option<u32>,
  pub depth: Option<usize>,
  // None borrows the non-empty BuildInfo list until the first graph mutation.
  // An owned empty list avoids a module lookup and stays empty after clear().
  pub(super) optimization_bailout: Option<Vec<OptimizationBailoutItem>>,
}

impl ModuleGraphModule {
  pub fn new(module_identifier: ModuleIdentifier) -> Self {
    Self {
      outgoing_connections: Default::default(),
      incoming_connections: Default::default(),
      issuer: ModuleIssuer::Unset,
      // exec_order: usize::MAX,
      module_identifier,
      all_dependencies: Default::default(),
      pre_order_index: None,
      post_order_index: None,
      depth: None,
      optimization_bailout: Some(Vec::new()),
    }
  }

  #[inline]
  pub fn add_incoming_connection(&mut self, connection_id: ModuleGraphConnectionId) {
    self.incoming_connections.insert(connection_id);
  }

  pub fn remove_incoming_connection(&mut self, connection_id: &ModuleGraphConnectionId) {
    self.incoming_connections.remove(connection_id);
  }

  #[inline]
  pub fn add_outgoing_connection(&mut self, connection_id: ModuleGraphConnectionId) {
    self.outgoing_connections.insert(connection_id);
  }

  #[inline]
  pub fn reserve_outgoing_connections(&mut self, additional: usize) {
    self.outgoing_connections.reserve(additional);
  }

  pub fn remove_outgoing_connection(&mut self, connection_id: &ModuleGraphConnectionId) {
    self.outgoing_connections.remove(connection_id);
  }

  pub fn incoming_connections(&self) -> &FxHashSet<ModuleGraphConnectionId> {
    &self.incoming_connections
  }

  pub fn outgoing_connections(&self) -> &FxHashSet<ModuleGraphConnectionId> {
    &self.outgoing_connections
  }

  pub fn all_dependencies(&self) -> &[DependencyId] {
    &self.all_dependencies
  }

  pub(crate) fn all_dependencies_mut(&mut self) -> &mut Vec<DependencyId> {
    &mut self.all_dependencies
  }

  pub fn set_issuer_if_unset(&mut self, issuer: Option<ModuleIdentifier>) {
    if matches!(self.issuer, ModuleIssuer::Unset) {
      self.issuer = ModuleIssuer::from_identifier(issuer);
    }
  }

  pub fn set_issuer(&mut self, issuer: ModuleIssuer) {
    self.issuer = issuer;
  }

  pub fn issuer(&self) -> &ModuleIssuer {
    &self.issuer
  }

  pub(crate) fn set_build_bailouts(&mut self, build: &[OptimizationBailoutItem]) {
    if build.is_empty() {
      return;
    }
    if let Some(items) = &mut self.optimization_bailout
      && !items.is_empty()
    {
      // Preserve diagnostics added before the build completed.
      items.extend_from_slice(build);
    } else {
      self.optimization_bailout = None;
    }
  }

  pub fn optimization_bailout<'a>(
    &'a self,
    graph: &'a ModuleGraph,
  ) -> &'a Vec<OptimizationBailoutItem> {
    self.optimization_bailout.as_ref().unwrap_or_else(|| {
      &graph
        .module_by_identifier(&self.module_identifier)
        .expect("should have built module")
        .build_info()
        .optimization_bailouts
    })
  }
}
