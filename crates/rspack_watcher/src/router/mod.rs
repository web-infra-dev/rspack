mod dir_routes;
mod dispatch;
mod routes;

pub(crate) use dir_routes::{DetachedSymlinks, DirRoutes, ForwardParents, OutgoingSymlinkTarget};
pub(crate) use dispatch::{SmallVisited, SubscriptionRouter};
pub use routes::WatcherSubKind;
use rspack_paths::InternedPath;

use crate::{FsEventKind, paths::LogicalPath};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeliveryRole {
  Directory,
  Entry,
  Missing,
}

pub(crate) struct Delivery {
  pub(crate) logical: LogicalPath,
  pub(crate) role: DeliveryRole,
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
