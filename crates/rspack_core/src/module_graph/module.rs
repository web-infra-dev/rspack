use std::{
  borrow::Cow,
  sync::{Arc, OnceLock},
};

use parking_lot::Mutex;
use rspack_cacheable::{
  cacheable,
  with::{Skip, Unsupported},
};
use rustc_hash::FxHashSet;

use crate::{
  Context, DependencyId, ModuleGraph, ModuleGraphConnectionId, ModuleIdentifier, ModuleIssuer,
};

#[cacheable]
#[derive(Debug, Clone)]
pub enum OptimizationBailoutItem {
  Message(String),
  SideEffects {
    node_type: String,
    loc: String,
    short_id: String,
  },
  // Concatenation runs during seal, after the persistent module graph snapshot.
  Deferred(#[cacheable(with=Unsupported)] Arc<DeferredBailout>),
}

type RenderBailout = Box<dyn FnOnce(&ModuleGraph, &Context) -> String + Send>;

/// Readers provide the graph that owns this bailout. Only the first reader
/// consumes the captured inputs, and graph clones share the resulting text.
#[derive(derive_more::Debug)]
pub struct DeferredBailout {
  #[debug(skip)]
  render: Mutex<Option<RenderBailout>>,
  message: OnceLock<String>,
}

impl OptimizationBailoutItem {
  pub fn deferred(render: impl FnOnce(&ModuleGraph, &Context) -> String + Send + 'static) -> Self {
    Self::Deferred(Arc::new(DeferredBailout {
      render: Mutex::new(Some(Box::new(render))),
      message: OnceLock::new(),
    }))
  }

  pub fn message(&self, graph: &ModuleGraph, context: &Context) -> Cow<'_, str> {
    match self {
      Self::Message(message) => Cow::Borrowed(message),
      Self::Deferred(deferred) => Cow::Borrowed(deferred.message.get_or_init(|| {
        let render = deferred
          .render
          .lock()
          .take()
          .expect("should have a bailout renderer");
        render(graph, context)
      })),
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

#[cacheable]
#[derive(Debug, Clone)]
pub struct ModuleGraphModule {
  // edges from module to module
  outgoing_connections: FxHashSet<ModuleGraphConnectionId>,
  // incoming connections will regenerate by persistent cache recovery.
  #[cacheable(with=Skip)]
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
  pub optimization_bailout: Vec<OptimizationBailoutItem>,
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
      optimization_bailout: vec![],
    }
  }

  pub fn add_incoming_connection(&mut self, connection_id: ModuleGraphConnectionId) {
    self.incoming_connections.insert(connection_id);
  }

  pub fn remove_incoming_connection(&mut self, connection_id: &ModuleGraphConnectionId) {
    self.incoming_connections.remove(connection_id);
  }

  pub fn add_outgoing_connection(&mut self, connection_id: ModuleGraphConnectionId) {
    self.outgoing_connections.insert(connection_id);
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

  pub(crate) fn optimization_bailout_mut(&mut self) -> &mut Vec<OptimizationBailoutItem> {
    &mut self.optimization_bailout
  }
}
