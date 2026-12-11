mod dispatch;
mod routes;

pub(crate) use dispatch::SubscriptionRouter;
pub(crate) use routes::DirRoutes;
pub use routes::WatcherSubKind;
use rspack_paths::InternedPath;

use crate::{FsEventKind, paths::LogicalPath};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObservationScope {
  Direct,
  Bubbled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeliveryRole {
  Directory,
  Entry,
  Missing,
}

pub(crate) struct Delivery {
  pub(crate) logical: LogicalPath,
  pub(crate) role: DeliveryRole,
  pub(crate) scope: ObservationScope,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct PresentObservation<'a> {
  pub(crate) target: &'a InternedPath,
  pub(crate) norm: &'a InternedPath,
  pub(crate) kind: FsEventKind,
  pub(crate) effective_dir: bool,
  pub(crate) is_symlink: bool,
  pub(crate) watch_event_time: Option<u64>,
}
