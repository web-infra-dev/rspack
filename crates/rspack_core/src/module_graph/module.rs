use std::{
  borrow::Cow,
  fmt,
  sync::{Arc, LazyLock},
};

use rspack_cacheable::{
  cacheable,
  with::{AsString, Skip},
};
use rustc_hash::FxHashSet;

use crate::{DependencyId, ModuleGraphConnectionId, ModuleIdentifier, ModuleIssuer};

#[cacheable]
#[derive(Debug, Clone)]
pub enum OptimizationBailoutItem {
  Message(String),
  SideEffects {
    node_type: String,
    loc: String,
    short_id: String,
  },
  Deferred(DeferredBailout),
}

type RenderBailout = Box<dyn FnOnce() -> String + Send + Sync>;

/// The first reader replaces the captured inputs with the message. Graph clones
/// share that result, and persistent cache entries store only the text.
#[cacheable(with=AsString)]
#[derive(Debug, Clone)]
pub struct DeferredBailout(Arc<LazyLock<String, RenderBailout>>);

impl DeferredBailout {
  fn new(render: impl FnOnce() -> String + Send + Sync + 'static) -> Self {
    Self(Arc::new(LazyLock::new(Box::new(render))))
  }
}

impl rspack_cacheable::with::AsStringConverter for DeferredBailout {
  fn to_string(&self) -> rspack_cacheable::Result<String> {
    Ok(self.0.as_str().to_owned())
  }

  fn from_str(message: &str) -> rspack_cacheable::Result<Self> {
    let message = message.to_owned();
    Ok(Self::new(move || message))
  }
}

impl OptimizationBailoutItem {
  pub fn deferred(render: impl FnOnce() -> String + Send + Sync + 'static) -> Self {
    Self::Deferred(DeferredBailout::new(render))
  }

  pub fn message(&self) -> Cow<'_, str> {
    match self {
      Self::Message(message) => Cow::Borrowed(message),
      Self::Deferred(message) => Cow::Borrowed(message.0.as_str()),
      Self::SideEffects { .. } => Cow::Owned(self.to_string()),
    }
  }
}

impl fmt::Display for OptimizationBailoutItem {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Message(msg) => f.write_str(msg),
      Self::Deferred(message) => f.write_str(&message.0),
      Self::SideEffects {
        node_type,
        loc,
        short_id,
      } => {
        write!(
          f,
          "{node_type} with side_effects in source code at {short_id}:{loc}"
        )
      }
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
