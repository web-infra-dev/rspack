use std::{borrow::Cow, fmt::Write as _, sync::Arc};

use rspack_cacheable::{
  cacheable,
  with::{AsPreset, Unsupported},
};
use rspack_util::concat_string;
use rustc_hash::FxHashSet;
use smol_str::SmolStr;

use crate::{
  Compilation, ConcatenationBailout, DependencyId, DependencyLocation, ModuleGraph,
  ModuleGraphConnectionId, ModuleIdentifier, ModuleIssuer,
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
    #[cacheable(with=AsPreset)]
    node_type: SmolStr,
    loc: DependencyLocation,
    module: ModuleIdentifier,
  },
  Deferred {
    module: ModuleIdentifier,
    #[cacheable(with=Unsupported)]
    reason: Arc<dyn OptimizationBailoutReason>,
  },
  Concatenation {
    module: ModuleIdentifier,
    #[cacheable(with=Unsupported)]
    reason: ConcatenationBailout,
  },
}

impl OptimizationBailoutItem {
  pub fn message(&self, graph: &ModuleGraph, compilation: &Compilation) -> Cow<'_, str> {
    match self {
      Self::Message(message) => Cow::Borrowed(message),
      Self::Concatenation { module, reason } => Cow::Owned(concat_string!(
        "ModuleConcatenation bailout: ",
        reason.detail(*module, compilation)
      )),
      Self::Deferred { module, reason } => Cow::Owned(reason.message(*module, graph, compilation)),
      Self::SideEffects {
        node_type,
        loc,
        module,
      } => {
        const REASON: &str = " with side_effects in source code at ";
        // Locations took 6–12 bytes in the React Dashboard benchmark.
        // Reserve a few extra bytes for longer ranges.
        const LOCATION_HINT: usize = 16;

        let short_id = graph.module_by_identifier(module).map_or_else(
          || Cow::Owned(compilation.options.context.shorten(module.as_str())),
          |module| module.readable_identifier(&compilation.options.context),
        );
        let mut message = String::with_capacity(
          node_type.len() + REASON.len() + short_id.len() + 1 + LOCATION_HINT,
        );
        message.push_str(node_type);
        message.push_str(REASON);
        message.push_str(&short_id);
        message.push(':');
        write!(message, "{loc}").expect("infallible write to String");
        Cow::Owned(message)
      }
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

  pub(crate) fn optimization_bailout_mut(&mut self) -> &mut Vec<OptimizationBailoutItem> {
    &mut self.optimization_bailout
  }
}
