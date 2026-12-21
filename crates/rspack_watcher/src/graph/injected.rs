use std::{collections::VecDeque, sync::Arc};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_node::DirNode,
  engine::WatcherEngine,
  engine_effects::is_path_missing_error,
  messages::EngineMsg,
  rebind::spawn_resolve_link,
  types::{ChangeKind, DirEvent, LiveStatFlags, SubConsumer},
};
use crate::{
  FsEventKind,
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
  scan::ScanMode,
};

#[derive(Default)]
pub(crate) struct InjectedQueue {
  pending: VecDeque<(InternedPath, FsEventKind)>,
  resolve_in_flight: bool,
  stats_in_flight: usize,
}

impl InjectedQueue {
  pub(crate) fn push(&mut self, path: InternedPath, kind: FsEventKind) {
    self.pending.push_back((path, kind));
  }

  pub(crate) fn pop_front(&mut self) -> Option<(InternedPath, FsEventKind)> {
    self.pending.pop_front()
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.pending.is_empty()
  }

  pub(crate) fn on_resolve_started(&mut self) {
    self.resolve_in_flight = true;
  }

  pub(crate) fn on_resolve_finished(&mut self) {
    self.resolve_in_flight = false;
  }

  pub(crate) fn on_stat_started(&mut self) {
    self.stats_in_flight += 1;
  }

  pub(crate) fn on_stat_finished(&mut self) {
    self.stats_in_flight = self.stats_in_flight.saturating_sub(1);
  }

  pub(crate) fn has_in_flight(&self) -> bool {
    self.resolve_in_flight || self.stats_in_flight > 0
  }

  pub(crate) fn clear(&mut self) {
    self.pending.clear();
    self.resolve_in_flight = false;
    self.stats_in_flight = 0;
  }
}

impl WatcherEngine {
  pub(crate) fn has_pending_injected_work(&self) -> bool {
    self.injected.has_in_flight()
      || self.dirs.values().any(|dw| {
        dw.active_stats
          .values()
          .any(|(again, flags)| *again && flags.injected)
      })
  }

  pub(crate) fn handle_trigger_injected(&mut self, path: InternedPath, kind: FsEventKind) {
    self.injected.push(path, kind);
    self.pump_next_injected();
  }

  fn has_matching_symlink_dir_sub(
    &self,
    logical_path: &InternedPath,
    physical_path: &InternedPath,
  ) -> bool {
    for ancestor in physical_path.as_path().ancestors().skip(1) {
      let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
      let Some(&dir_id) = self.dir_by_path.get(&ancestor_norm) else {
        continue;
      };
      let Some(dw) = self.dirs.get(dir_id) else {
        continue;
      };
      if !dw.exists || !dw.nested_watching {
        continue;
      }
      for &sub_id in &dw.self_subs {
        let Some(sub) = self.subs.get(sub_id) else {
          continue;
        };
        if !sub.is_active() {
          continue;
        }
        if let SubConsumer::ExternalDir { logical, .. } = &sub.consumer {
          let logical_norm = logical.normalized_dir();
          if logical_norm != dw.path && logical_path.as_path().starts_with(logical_norm.as_path()) {
            return true;
          }
        }
      }
    }
    false
  }

  pub(crate) fn on_injected_resolved(
    &mut self,
    path: InternedPath,
    physical: Option<InternedPath>,
    kind: FsEventKind,
    ignored: bool,
  ) {
    self.injected.on_resolve_finished();
    if !ignored {
      self.inject_path_event(&path, kind, true, false);
      if let Some(real_path) = physical
        && real_path != path
      {
        let suppress_dir_events = !self.has_matching_symlink_dir_sub(&path, &real_path);
        self.inject_path_event(&real_path, kind, true, suppress_dir_events);
      }
    }
    self.pump_next_injected();
  }

  pub(crate) fn pump_next_injected(&mut self) {
    if self.closed || self.injected.is_empty() {
      return;
    }
    while !self.closed && !self.has_pending_injected_work() {
      let Some((path, kind)) = self.injected.pop_front() else {
        break;
      };
      if !self.follow_symlinks && self.ignored.is_none() {
        self.inject_path_event(&path, kind, true, false);
        continue;
      }
      self.injected.on_resolve_started();
      let path_arg = path.clone();
      let tx = self.engine_tx.clone();
      let ignored = Arc::clone(&self.ignored);
      let follow_symlinks = self.follow_symlinks;
      super::spawn_detached(async move {
        if !ignored.is_none() && ignored.is_ignored(path_arg.as_str()).await {
          tx.send(EngineMsg::InjectedResolved {
            path,
            physical: None,
            kind,
            ignored: true,
          });
          return;
        }
        let physical = if follow_symlinks {
          let (resolved, _) =
            spawn_resolve_link(LogicalPath::new(path_arg.clone()), false, false).await;
          let candidate = (resolved[0] != path_arg).then(|| resolved[0].clone());
          match candidate {
            Some(real_path)
              if !(!ignored.is_none() && ignored.is_ignored(real_path.as_str()).await) =>
            {
              Some(real_path)
            }
            _ => None,
          }
        } else {
          None
        };
        tx.send(EngineMsg::InjectedResolved {
          path,
          physical,
          kind,
          ignored: false,
        });
      });
      break;
    }
  }

  pub(crate) fn inject_path_event(
    &mut self,
    path: &InternedPath,
    kind: FsEventKind,
    injected: bool,
    suppress_dir_events: bool,
  ) {
    let appeared = kind == FsEventKind::Create;
    let explicit_remove = kind == FsEventKind::Remove;
    let norm = normalize_dir_path(path);
    if let Some(owner_path) = DirNode::owner_path(path) {
      if let Some(&dir_id) = self.dir_by_path.get(&owner_path) {
        self.request_live_entry_stat_with_flags(
          dir_id,
          path.clone(),
          LiveStatFlags {
            appeared,
            explicit_remove,
            injected,
            suppress_dir_events,
          },
        );
      } else if injected && !suppress_dir_events {
        if let Some(&dir_id) = self.dir_by_path.get(&norm) {
          if self
            .dirs
            .get(dir_id)
            .is_some_and(|dw| dw.exists && dw.nested_watching)
          {
            let change_kind = if appeared {
              ChangeKind::AddDir
            } else {
              ChangeKind::Change
            };
            self.dispatch_queue.push_back(DirEvent::DirChanged {
              dir: dir_id,
              item: norm.clone(),
              safe_time: current_time(),
              initial: false,
              kind: change_kind,
            });
          }
        } else {
          let mut cursor = owner_path.ancestors().skip(1);
          for ancestor in &mut cursor {
            let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
            if let Some(&ancestor_id) = self.dir_by_path.get(&ancestor_norm)
              && self
                .dirs
                .get(ancestor_id)
                .is_some_and(|dw| dw.exists && dw.nested_watching)
            {
              let missing_on_disk = match std::fs::metadata(os_dir_path(path).as_ref()) {
                Ok(_) => false,
                Err(err) => is_path_missing_error(&err),
              };
              let change_kind = if explicit_remove || missing_on_disk {
                ChangeKind::Unlink
              } else {
                ChangeKind::Change
              };
              self.dispatch_queue.push_back(DirEvent::DirChanged {
                dir: ancestor_id,
                item: path.clone(),
                safe_time: current_time(),
                initial: false,
                kind: change_kind,
              });
              break;
            }
          }
        }
      }
    }
    if kind == FsEventKind::Remove
      && let Some(&dir_id) = self.dir_by_path.get(&norm)
    {
      self.schedule_scan(dir_id, ScanMode::Incremental);
    }
  }
}
