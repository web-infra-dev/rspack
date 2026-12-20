use qfilter::{Builder, Filter};
use rayon::iter::{IntoParallelIterator, IntoParallelRefIterator, ParallelIterator};
use rspack_cacheable::cacheable;
use rspack_error::Result;
use rspack_util::{current_time, fx_hash::FxDashMap};

use super::{
  CacheCodec, CacheKey,
  db::{
    CacheKeys, Database,
    DatabaseFamily::{Cache, Metadata},
    DatabaseWrite, hash_key,
  },
  file_cache_strategy::FileCacheHandle,
};
use crate::Logger;

const INDEX_KEY: &str = "age";
const WINDOWS: usize = 3;
const HISTORY_KEYS: [&str; WINDOWS + 1] = ["age/0", "age/1", "age/2", INDEX_KEY];
const SHARDS: usize = 16;

#[cacheable]
#[derive(PartialEq)]
struct Index {
  window_ms: u64,
  epochs: [Option<u64>; WINDOWS],
  next_gc: u64,
}

type SavedWindow = [Option<Vec<u32>>; SHARDS];

#[derive(Debug)]
enum AccessFilter {
  Filter(Filter),
  // Losing a fingerprint could evict a live entry. Protect the whole shard instead.
  KeepAll,
}

impl Default for AccessFilter {
  fn default() -> Self {
    Filter::with_fingerprint_size(0, u32::BITS as u8).map_or(Self::KeepAll, Self::Filter)
  }
}

impl AccessFilter {
  fn insert(&mut self, hash: u64) {
    if let Self::Filter(filter) = self
      && filter.insert_fingerprint(false, hash).is_err()
    {
      *self = Self::KeepAll;
    }
  }

  fn merge(&mut self, incoming: Self) -> bool {
    let Self::Filter(current) = self else {
      return false;
    };
    let Self::Filter(delta) = incoming else {
      *self = Self::KeepAll;
      return true;
    };
    if current.is_empty() {
      *current = delta;
      return true;
    }
    let before = current.len();
    // A sorted merge rebuilds the whole filter. Insert sparse updates in place.
    let result = if delta.len() <= before / 8 {
      delta
        .fingerprints()
        .try_for_each(|fp| current.insert_fingerprint(false, fp).map(|_| ()))
    } else {
      current.merge(false, &delta)
    };
    if result.is_err() {
      *self = Self::KeepAll;
      return true;
    }
    current.len() != before
  }

  fn contains(&self, hash: u64) -> bool {
    match self {
      Self::Filter(filter) => filter.contains_fingerprint(hash),
      Self::KeepAll => true,
    }
  }
}

// Swapped together with pending writes so concurrent hits go to the next flush.
#[derive(Default)]
pub struct AccessLog {
  shards: Option<FxDashMap<usize, AccessFilter>>,
}

impl AccessLog {
  pub fn record(&self, key: &CacheKey) {
    if let Some(shards) = &self.shards {
      let hash = hash_key(key);
      shards.entry(shard_for(hash)).or_default().insert(hash);
    }
  }

  pub fn take(&mut self) -> Self {
    Self {
      shards: self.shards.as_mut().map(std::mem::take),
    }
  }

  fn is_empty(&self) -> bool {
    self.shards.as_ref().is_none_or(FxDashMap::is_empty)
  }
}

#[derive(Debug)]
struct Window {
  epoch: u64,
  shards: [AccessFilter; SHARDS],
}

impl Window {
  fn encode(&self, codec: &CacheCodec) -> Result<Vec<u8>> {
    let saved: SavedWindow = self.shards.each_ref().map(|shard| match shard {
      AccessFilter::Filter(filter) => Some(filter.fingerprints().map(|fp| fp as u32).collect()),
      AccessFilter::KeepAll => None,
    });
    codec.encode(&saved)
  }
}

#[derive(Debug)]
pub struct Windows {
  window_ms: u64,
  next_gc: u64,
  windows: [Option<Box<Window>>; WINDOWS],
}

#[derive(Debug)]
pub enum AccessHistory {
  Disable { clear: bool },
  Enable(Windows),
}

impl AccessHistory {
  pub fn restore(&mut self, db: &Database, handle: &FileCacheHandle) -> AccessLog {
    if handle.is_readonly() {
      return AccessLog::default();
    }
    *self = Self::open(db, handle.max_age(), handle.codec()).unwrap_or_else(|error| {
      handle
        .logger()
        .warn(format!("Failed to load cache access history: {error:#}"));
      Self::Disable { clear: false }
    });
    AccessLog {
      shards: matches!(self, Self::Enable(_)).then(FxDashMap::default),
    }
  }

  fn open(db: &Database, max_age: Option<u64>, codec: &CacheCodec) -> Result<Self> {
    let data = db.get(Metadata, &CacheKey::new(INDEX_KEY))?;
    let Some(age) = max_age.filter(|&age| age != 0) else {
      return Ok(Self::Disable {
        clear: data.is_some(),
      });
    };

    // The current half-maxAge window and its two predecessors cover at least maxAge.
    let window_ms = age.saturating_mul(500);
    let now = current_time() / window_ms;
    let fresh = || {
      Self::Enable(Windows {
        window_ms,
        next_gc: 0,
        windows: Default::default(),
      })
    };
    let Some(index) = data.and_then(|bytes| codec.decode::<Index>(&bytes).ok()) else {
      return Ok(fresh());
    };
    if index.window_ms != window_ms || index.epochs.iter().flatten().any(|&e| e > now) {
      return Ok(fresh());
    }

    let mut history = Windows {
      window_ms,
      next_gc: index.next_gc,
      windows: Default::default(),
    };
    for (i, epoch) in index.epochs.into_iter().enumerate() {
      let Some(epoch) = epoch.filter(|&e| now - e < WINDOWS as u64) else {
        continue;
      };
      let Some(saved) = db
        .get(Metadata, &CacheKey::new(HISTORY_KEYS[i]))?
        .and_then(|bytes| codec.decode::<SavedWindow>(&bytes).ok())
      else {
        return Ok(fresh());
      };
      history.windows[i] = Some(Box::new(Window {
        epoch,
        shards: saved.map(|fps| {
          fps
            .and_then(restore_filter)
            .map_or(AccessFilter::KeepAll, AccessFilter::Filter)
        }),
      }));
    }
    Ok(Self::Enable(history))
  }

  pub fn needs_flush(&self, accesses: &AccessLog, db: &Database) -> bool {
    if !accesses.is_empty() {
      return true;
    }
    let due = match self {
      Self::Disable { clear } => *clear,
      Self::Enable(history) => history.next_gc <= current_time() / history.window_ms,
    };
    due && !db.is_empty()
  }

  pub fn update<'a>(
    &'a mut self,
    accesses: AccessLog,
    entries: &FxDashMap<CacheKey, impl Send + Sync>,
    db: &'a Database,
    codec: &CacheCodec,
  ) -> Result<MaxAgeWrites<'a>> {
    let mut writes = MaxAgeWrites::default();
    let history = match self {
      Self::Disable { clear } => {
        if std::mem::take(clear) {
          writes.history =
            HISTORY_KEYS.map(|key| Some(DatabaseWrite::Delete(Metadata, key.into())));
        }
        return Ok(writes);
      }
      Self::Enable(history) => history,
    };

    // The batch must never contain both a put and a delete for the same key.
    entries
      .par_iter()
      .for_each(|entry| accesses.record(entry.key()));
    // Timestamp at flush so a delayed flush only extends retention.
    let now = current_time() / history.window_ms;
    let before = history.index();
    if let Some((slot, window)) = history.update(now, accesses) {
      writes.history[slot] = Some(DatabaseWrite::Put(
        Metadata,
        HISTORY_KEYS[slot].into(),
        window.encode(codec)?,
      ));
    }

    if history.next_gc == 0 {
      // Give existing entries a full observation period before the first scan.
      history.next_gc = now + WINDOWS as u64;
    } else if now >= history.next_gc {
      history.next_gc = now + 1;
      writes.expired = Some(ExpiredKeys {
        history,
        keys: db.cache_keys()?,
      });
    }
    let index = history.index();
    if index != before {
      writes.history[WINDOWS] = Some(DatabaseWrite::Put(
        Metadata,
        INDEX_KEY.into(),
        codec.encode(&index)?,
      ));
    }
    Ok(writes)
  }
}

impl Windows {
  fn index(&self) -> Index {
    Index {
      window_ms: self.window_ms,
      epochs: self.windows.each_ref().map(|w| w.as_ref().map(|w| w.epoch)),
      next_gc: self.next_gc,
    }
  }

  // Rotate even on flushes without hits. Only the current window can gain fingerprints.
  fn update(&mut self, now: u64, accesses: AccessLog) -> Option<(usize, &Window)> {
    for slot in &mut self.windows {
      if let Some(window) = slot {
        if window.epoch > now {
          // A backwards clock jump requires a fresh observation period.
          self.next_gc = 0;
          *slot = None;
        } else if now - window.epoch >= WINDOWS as u64 {
          *slot = None;
        }
      }
    }

    let shards = accesses.shards.filter(|shards| !shards.is_empty())?;
    let slot = (now % WINDOWS as u64) as usize;
    let window = self.windows[slot].get_or_insert_with(|| {
      Box::new(Window {
        epoch: now,
        shards: Default::default(),
      })
    });
    let mut changed = false;
    for (id, incoming) in shards {
      changed |= window.shards[id].merge(incoming);
    }
    changed.then_some((slot, window))
  }

  fn contains(&self, hash: u64) -> bool {
    let shard = shard_for(hash);
    self
      .windows
      .iter()
      .flatten()
      .any(|window| window.shards[shard].contains(hash))
  }
}

#[derive(Default)]
pub struct MaxAgeWrites<'a> {
  expired: Option<ExpiredKeys<'a>>,
  history: [Option<DatabaseWrite>; HISTORY_KEYS.len()],
}

impl MaxAgeWrites<'_> {
  pub fn into_iter(self) -> impl Iterator<Item = Result<DatabaseWrite>> {
    self
      .history
      .into_iter()
      .flatten()
      .map(Ok)
      .chain(self.expired.into_iter().flat_map(ExpiredKeys::into_iter))
  }

  pub fn into_par_iter(self) -> impl ParallelIterator<Item = Result<DatabaseWrite>> {
    self.history.into_par_iter().flatten().map(Ok).chain(
      self
        .expired
        .into_par_iter()
        .flat_map(ExpiredKeys::into_par_iter),
    )
  }
}

struct ExpiredKeys<'a> {
  history: &'a Windows,
  keys: CacheKeys<'a>,
}

impl<'a> ExpiredKeys<'a> {
  fn shard(&self, shard: u32) -> impl Iterator<Item = Result<DatabaseWrite>> + use<'a> {
    let history = self.history;
    self
      .keys
      .iter(shard, move |hash| !history.contains(hash))
      .map(|key| key.map(|key| DatabaseWrite::Delete(Cache, key)))
  }

  fn into_iter(self) -> impl Iterator<Item = Result<DatabaseWrite>> {
    self.keys.shards().flat_map(move |shard| self.shard(shard))
  }

  fn into_par_iter(self) -> impl ParallelIterator<Item = Result<DatabaseWrite>> {
    self
      .keys
      .shards()
      .into_par_iter()
      .flat_map_iter(move |shard| self.shard(shard))
  }
}

// qfilter uses the low 32 bits. The high bits select an independent shard.
fn shard_for(hash: u64) -> usize {
  (hash >> (64 - SHARDS.ilog2())) as usize
}

fn restore_filter(fingerprints: Vec<u32>) -> Option<Filter> {
  if !fingerprints.is_sorted() {
    return None;
  }
  let filter = Filter::with_fingerprint_size(fingerprints.len() as u64, u32::BITS as u8).ok()?;
  let mut builder = Builder::new(filter);
  for fp in fingerprints {
    builder.insert_fingerprint(false, u64::from(fp)).ok()?;
  }
  Some(builder.into_filter())
}
