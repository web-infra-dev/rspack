use std::ops::Range;

use qfilter::Filter;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use rspack_cacheable::cacheable;
use rspack_error::{Error, Result};
use rspack_util::{current_time, fx_hash::FxDashSet};

use super::{
  CacheCodec, CacheKey,
  db::{
    CacheKeys, Database,
    DatabaseFamily::{Cache, Metadata},
    DatabaseWrite,
  },
  file_cache_strategy::FileCacheHandle,
};
use crate::Logger;

/// Number of complete access windows since the Unix epoch.
type WindowEpoch = u64;

const WINDOWS_INDEX_KEY: &str = "age";
const WINDOW_COUNT: usize = 8;
const HISTORY_KEYS: [&str; WINDOW_COUNT + 1] = [
  "age/0",
  "age/1",
  "age/2",
  "age/3",
  "age/4",
  "age/5",
  "age/6",
  "age/7",
  WINDOWS_INDEX_KEY,
];

#[cacheable]
#[derive(Debug)]
struct WindowsIndex {
  window_ms: u64,
  // Slots cover [next_gc_epoch - WINDOW_COUNT, next_gc_epoch). Zero starts observation.
  next_gc_epoch: WindowEpoch,
}

impl WindowsIndex {
  fn current_epoch(&self) -> WindowEpoch {
    current_time() / self.window_ms
  }

  fn slots_to_restore(&self) -> impl Iterator<Item = usize> {
    // Keep slots that could still be live if the clock moves back before the first flush.
    let epoch = self.current_epoch().min(self.next_gc_epoch);
    let oldest = (epoch + 1).saturating_sub(WINDOW_COUNT as u64);
    window_slots(oldest..self.next_gc_epoch)
  }
}

#[derive(Debug)]
pub enum AccessHistory {
  Disabled { clear_pending: bool },
  Enabled(AccessWindows),
}

impl AccessHistory {
  pub fn restore(&mut self, db: &Database, handle: &FileCacheHandle) {
    if handle.is_readonly() {
      return;
    }
    *self = Self::load(db, handle.max_age(), handle.codec()).unwrap_or_else(|error| {
      handle
        .logger()
        .warn(format!("Failed to load cache access history: {error:#}"));
      // Discard stale history with the next batch so untracked writes get a full maxAge.
      Self::Disabled {
        clear_pending: true,
      }
    });
  }

  fn load(db: &Database, max_age: Option<u64>, codec: &CacheCodec) -> Result<Self> {
    let data = db.get(Metadata, &CacheKey::new(WINDOWS_INDEX_KEY))?;
    let Some(age) = max_age.filter(|&age| age != 0) else {
      return Ok(Self::Disabled {
        clear_pending: data.is_some(),
      });
    };

    // The current window may be partial, so the other windows must cover maxAge.
    let window_ms = age.saturating_mul(1000).div_ceil((WINDOW_COUNT - 1) as u64);
    let windows = match data.and_then(|bytes| codec.decode::<WindowsIndex>(&bytes).ok()) {
      Some(index) if index.window_ms == window_ms => AccessWindows::load_filters(db, index)?,
      _ => AccessWindows::new(window_ms),
    };
    Ok(Self::Enabled(windows))
  }

  pub fn needs_update(&self) -> bool {
    match self {
      Self::Disabled { clear_pending } => *clear_pending,
      Self::Enabled(windows) => {
        windows.action_at(windows.index.current_epoch()) != WindowAction::Keep
      }
    }
  }

  pub fn update<'a>(
    &'a mut self,
    accessed_key_hashes: Option<FxDashSet<u64>>,
    db: &'a Database,
    codec: &CacheCodec,
  ) -> Result<AccessHistoryUpdate<'a>> {
    let mut update = AccessHistoryUpdate::default();
    if let Self::Disabled { clear_pending } = self
      && std::mem::take(clear_pending)
    {
      update.clear_history();
    }
    let (Self::Enabled(windows), Some(accessed_key_hashes)) = (self, accessed_key_hashes) else {
      return Ok(update);
    };

    let epoch = windows.index.current_epoch();
    let action = windows.action_at(epoch);
    match action {
      WindowAction::Keep => {}
      WindowAction::Reset => {
        windows.reset(epoch);
        if !db.is_empty() {
          update.clear_history();
        }
      }
      WindowAction::Collect => windows.rotate(epoch, &mut update),
    }

    match windows.update_filter(epoch, accessed_key_hashes) {
      Ok(Some((slot, filter))) => update.put_filter(slot, filter)?,
      Ok(None) => {}
      Err(_) => {
        // Reset the windows to avoid evicting live keys with missing fingerprints.
        *windows = AccessWindows::new(windows.index.window_ms);
        update.clear_history();
        return Ok(update);
      }
    }
    if action != WindowAction::Keep {
      update.put_index(&windows.index, codec)?;
    }
    if action == WindowAction::Collect {
      update.scan = Some((db.cache_keys()?, windows));
    }
    Ok(update)
  }
}

fn window_slot(epoch: WindowEpoch) -> usize {
  (epoch % WINDOW_COUNT as u64) as usize
}

// A long gap between builds can expire every slot, but each only needs clearing once.
fn window_slots(epochs: Range<WindowEpoch>) -> impl Iterator<Item = usize> {
  epochs.take(WINDOW_COUNT).map(window_slot)
}

#[derive(Debug, PartialEq, Eq)]
enum WindowAction {
  Keep,
  Reset,
  Collect,
}

#[derive(Debug)]
pub struct AccessWindows {
  index: WindowsIndex,
  // A literal length avoids duplicate drop-glue symbols in allocative builds.
  // The initializer in load_filters checks this against WINDOW_COUNT.
  filters: Box<[Option<Filter>; 8]>,
}

impl AccessWindows {
  fn new(window_ms: u64) -> Self {
    Self {
      index: WindowsIndex {
        window_ms,
        next_gc_epoch: 0,
      },
      filters: Default::default(),
    }
  }

  fn load_filters(db: &Database, index: WindowsIndex) -> Result<Self> {
    let mut filters = Box::new([const { None }; WINDOW_COUNT]);
    for slot in index.slots_to_restore() {
      let Some(bytes) = db.get(Metadata, &CacheKey::new(HISTORY_KEYS[slot]))? else {
        continue;
      };
      let Ok(filter) = postcard::from_bytes(&bytes) else {
        return Ok(Self::new(index.window_ms));
      };
      filters[slot] = Some(filter);
    }
    Ok(Self { index, filters })
  }

  fn action_at(&self, epoch: WindowEpoch) -> WindowAction {
    let next = self.index.next_gc_epoch;
    // A populated future slot during warmup indicates a clock rollback.
    if next == 0
      || next > epoch + WINDOW_COUNT as u64
      || window_slots(epoch + 1..next).any(|slot| self.filters[slot].is_some())
    {
      WindowAction::Reset
    } else if epoch >= next {
      WindowAction::Collect
    } else {
      WindowAction::Keep
    }
  }

  fn reset(&mut self, epoch: WindowEpoch) {
    self.filters.fill_with(|| None);
    self.index.next_gc_epoch = epoch + WINDOW_COUNT as u64;
  }

  fn rotate(&mut self, epoch: WindowEpoch, update: &mut AccessHistoryUpdate<'_>) {
    for slot in window_slots(self.index.next_gc_epoch..epoch + 1) {
      self.filters[slot] = None;
      update.delete_filter(slot);
    }
    self.index.next_gc_epoch = epoch + 1;
  }

  fn update_filter(
    &mut self,
    epoch: WindowEpoch,
    hashes: FxDashSet<u64>,
  ) -> Result<Option<(usize, &Filter)>, qfilter::Error> {
    let count = hashes.len() as u64;
    if count == 0 {
      return Ok(None);
    }
    let slot = window_slot(epoch);
    let filter = match &mut self.filters[slot] {
      Some(filter) => filter,
      empty @ None => empty.insert(Filter::with_fingerprint_size(count, u32::BITS as u8)?),
    };
    let mut changed = false;
    for hash in hashes {
      changed |= filter.insert_fingerprint(false, hash)?;
    }
    Ok(changed.then_some((slot, filter)))
  }

  fn expired_key_filter(&self) -> impl Fn(u64) -> bool + Copy {
    // After rotation the next slot is the oldest.
    let (newer, older) = self.filters.split_at(window_slot(self.index.next_gc_epoch));
    move |hash| {
      older
        .iter()
        .chain(newer)
        .rev()
        .flatten()
        .all(|filter| !filter.contains_fingerprint(hash))
    }
  }
}

#[derive(Default)]
pub struct AccessHistoryUpdate<'a> {
  history: [Option<DatabaseWrite>; HISTORY_KEYS.len()],
  scan: Option<(CacheKeys<'a>, &'a AccessWindows)>,
}

impl AccessHistoryUpdate<'_> {
  fn put_filter(&mut self, slot: usize, filter: &Filter) -> Result<()> {
    // Reusing the slot replaces its pending delete in the same batch.
    let key = HISTORY_KEYS[slot].into();
    let bytes = postcard::to_allocvec(filter).map_err(Error::from_error)?;
    self.history[slot] = Some(DatabaseWrite::Put(Metadata, key, bytes));
    Ok(())
  }

  fn delete_filter(&mut self, slot: usize) {
    self.history[slot] = Some(DatabaseWrite::Delete(Metadata, HISTORY_KEYS[slot].into()));
  }

  fn put_index(&mut self, index: &WindowsIndex, codec: &CacheCodec) -> Result<()> {
    let key = WINDOWS_INDEX_KEY.into();
    self.history[WINDOW_COUNT] = Some(DatabaseWrite::Put(Metadata, key, codec.encode(index)?));
    Ok(())
  }

  fn clear_history(&mut self) {
    self.history = HISTORY_KEYS.map(|key| Some(DatabaseWrite::Delete(Metadata, key.into())));
  }

  pub fn into_iter(self) -> impl Iterator<Item = Result<DatabaseWrite>> {
    let history = self.history.into_iter().flatten().map(Ok);
    let expired = self
      .scan
      .into_iter()
      .flat_map(|(keys, windows)| keys.into_iter(windows.expired_key_filter()));
    history.chain(expired.map(|key| key.map(|key| DatabaseWrite::Delete(Cache, key))))
  }

  pub fn into_par_iter(self) -> impl ParallelIterator<Item = Result<DatabaseWrite>> {
    let history = self.history.into_par_iter().flatten().map(Ok);
    let expired = self
      .scan
      .into_par_iter()
      .flat_map(|(keys, windows)| keys.into_par_iter(windows.expired_key_filter()));
    history.chain(expired.map(|key| key.map(|key| DatabaseWrite::Delete(Cache, key))))
  }
}
