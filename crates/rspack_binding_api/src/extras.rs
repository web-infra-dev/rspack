use napi::{
  Either, Env, JsString, Unknown,
  bindgen_prelude::{Either3, ToNapiValue},
};
use rspack_core::Extras;
use rspack_intern::{Atom, AtomMap};
use rspack_napi::unknown_to_json_value;

const SMALL_EXTRAS_BATCH_THRESHOLD: usize = 16;

#[napi]
pub fn extras_get_epoch() -> u32 {
  Extras::current_version()
}

#[napi(object, object_from_js = false)]
pub struct JsExtraKeySync<'env> {
  pub removed: bool,
  pub value: Option<Unknown<'env>>,
  pub in_sync: bool,
}

#[napi(object, object_from_js = false)]
pub struct JsExtrasDelta<'env> {
  pub removed: Option<Vec<JsString<'env>>>,
  pub updated_keys: Option<Vec<JsString<'env>>>,
  pub updated_values: Option<Vec<Unknown<'env>>>,
}

/// Reusable Rust-side sync tracker for JS Proxy-backed [`Extras`] wrappers
/// (used by `KnownBuildInfo` and reusable by `AssetInfo` or other extensible objects).
#[derive(Default)]
pub(crate) struct ExtrasSyncState {
  /// Global [`Extras::version`] once all keys have been synced; `None` until
  /// a full sync completes or the store is observed empty.
  synced_version: Option<u32>,
  /// Per-key versions synced to (or acknowledged by) the JS wrapper.
  synced_keys: AtomMap<u32>,
}

impl ExtrasSyncState {
  #[inline]
  pub(crate) fn is_in_sync(&self, extras: &Extras) -> bool {
    self.synced_version == Some(extras.version())
  }

  #[inline]
  fn try_mark_in_sync(&mut self, extras: &Extras) -> bool {
    if self.synced_keys.len() == extras.len()
      && extras
        .iter_with_version()
        .all(|(key, _, version)| self.synced_keys.get(key) == Some(&version))
    {
      self.synced_version = Some(extras.version());
      return true;
    }
    self.synced_version = None;
    false
  }

  /// Lazily syncs a single key (or only acknowledges its current Rust version
  /// when `ack_only` is `true`, skipping N-API value conversion).
  /// For small stores on non-ack reads, batches all remaining out-of-date keys
  /// into a single `JsExtrasDelta` so subsequent reads stay purely in JS.
  /// Returns `Either3::A(in_sync)` when no JS property mutation is needed,
  /// `Either3::B(JsExtraKeySync)` for a single-key update/removal, or
  /// `Either3::C(JsExtrasDelta)` for a batched sync.
  pub(crate) fn sync_key<'env>(
    &mut self,
    env: &'env Env,
    extras: &Extras,
    key: JsString<'_>,
    ack_only: bool,
  ) -> napi::Result<Either3<bool, JsExtraKeySync<'env>, JsExtrasDelta<'env>>> {
    if self.is_in_sync(extras) {
      return Ok(Either3::A(true));
    }
    if extras.is_empty() && self.synced_keys.is_empty() {
      self.synced_version = Some(extras.version());
      return Ok(Either3::A(true));
    }
    if !ack_only
      && extras.len() <= SMALL_EXTRAS_BATCH_THRESHOLD
      && self.synced_keys.len() <= SMALL_EXTRAS_BATCH_THRESHOLD
    {
      return Ok(match self.sync_all(env, extras)? {
        Either::A(in_sync) => Either3::A(in_sync),
        Either::B(delta) => Either3::C(delta),
      });
    }

    let key_utf8 = key.into_utf8()?;
    let key_str = key_utf8.as_str()?;

    if let Some((value, entry_version)) = extras.get_entry(key_str) {
      if self.synced_keys.get(key_str) == Some(&entry_version) {
        return Ok(Either3::A(self.try_mark_in_sync(extras)));
      }
      if !ack_only {
        let raw = unsafe { ToNapiValue::to_napi_value(env.raw(), value)? };
        self.synced_keys.insert(Atom::from(key_str), entry_version);
        let in_sync = self.try_mark_in_sync(extras);
        return Ok(Either3::B(JsExtraKeySync {
          removed: false,
          value: Some(unsafe { Unknown::from_raw_unchecked(env.raw(), raw) }),
          in_sync,
        }));
      }
      self.synced_keys.insert(Atom::from(key_str), entry_version);
      return Ok(Either3::A(self.try_mark_in_sync(extras)));
    }

    if self.synced_keys.remove(key_str).is_some() {
      let in_sync = self.try_mark_in_sync(extras);
      if !ack_only {
        return Ok(Either3::B(JsExtraKeySync {
          removed: true,
          value: None,
          in_sync,
        }));
      }
      return Ok(Either3::A(in_sync));
    }
    Ok(Either3::A(self.try_mark_in_sync(extras)))
  }

  /// Syncs all remaining out-of-date keys and marks this wrapper in sync with
  /// the current global [`Extras::version`].
  /// Returns `Either::A(true)` when already up-to-date, or `Either::B(JsExtrasDelta)`.
  pub(crate) fn sync_all<'env>(
    &mut self,
    env: &'env Env,
    extras: &Extras,
  ) -> napi::Result<Either<bool, JsExtrasDelta<'env>>> {
    if self.is_in_sync(extras) {
      return Ok(Either::A(true));
    }
    if extras.is_empty() && self.synced_keys.is_empty() {
      self.synced_version = Some(extras.version());
      return Ok(Either::A(true));
    }

    self.synced_version = None;
    let mut removed = Vec::new();
    if !self.synced_keys.is_empty() {
      for key in self.synced_keys.keys() {
        if !extras.contains_key(key) {
          removed.push(env.create_string(key.as_str())?);
        }
      }
      if !removed.is_empty() {
        self.synced_keys.retain(|key, _| extras.contains_key(key));
      }
    }

    let mut updated_keys = Vec::new();
    let mut updated_values = Vec::new();
    for (key, value, entry_version) in extras.iter_with_version() {
      if self.synced_keys.get(key) != Some(&entry_version) {
        let js_key = env.create_string(key.as_str())?;
        let raw = unsafe { ToNapiValue::to_napi_value(env.raw(), value)? };
        self.synced_keys.insert(key.clone(), entry_version);
        updated_keys.push(js_key);
        updated_values.push(unsafe { Unknown::from_raw_unchecked(env.raw(), raw) });
      }
    }

    self.synced_version = Some(extras.version());

    if removed.is_empty() && updated_keys.is_empty() {
      Ok(Either::A(true))
    } else {
      Ok(Either::B(JsExtrasDelta {
        removed: (!removed.is_empty()).then_some(removed),
        updated_keys: (!updated_keys.is_empty()).then_some(updated_keys),
        updated_values: (!updated_values.is_empty()).then_some(updated_values),
      }))
    }
  }

  /// Converts JS key/value pairs into `(Atom, Option<serde_json::Value>)` changes
  /// before acquiring mutable native borrows, so nested user getters cannot
  /// re-enter while native state is borrowed. Deleted or non-JSON values map to `None`.
  pub(crate) fn convert_commit_changes(
    keys: Vec<String>,
    values: Vec<Unknown<'_>>,
  ) -> napi::Result<Vec<(Atom, Option<serde_json::Value>)>> {
    if keys.len() != values.len() {
      return Err(napi::Error::from_reason(
        "Invalid extras commit payload: keys and values length mismatch".to_string(),
      ));
    }
    let mut changes = Vec::with_capacity(keys.len());
    for (key, value) in keys.into_iter().zip(values) {
      changes.push((Atom::from(key), unknown_to_json_value(value)?));
    }
    Ok(changes)
  }

  /// Applies pre-converted incremental changes into `extras`, updates this
  /// wrapper's sync versions, and returns the current global epoch if the
  /// wrapper remains fully in sync (or `0` otherwise).
  pub(crate) fn apply_commit_changes(
    &mut self,
    extras: &mut Extras,
    changes: Vec<(Atom, Option<serde_json::Value>)>,
  ) -> u32 {
    let was_in_sync = self.is_in_sync(extras);
    if let Some(patch) = extras.apply_changes(changes) {
      for (key, entry_version) in patch.entries {
        match entry_version {
          Some(entry_version) => {
            self.synced_keys.insert(key, entry_version);
          }
          None => {
            self.synced_keys.remove(&key);
          }
        }
      }
      if was_in_sync {
        self.synced_version = Some(patch.version);
      } else {
        self.try_mark_in_sync(extras);
      }
    } else if !was_in_sync {
      self.try_mark_in_sync(extras);
    }
    if self.is_in_sync(extras) {
      Extras::current_version()
    } else {
      0
    }
  }
}
