use napi::{Env, JsString, Unknown, bindgen_prelude::ToNapiValue};
use rspack_core::Extras;
use rspack_intern::{Atom, AtomMap};
use rspack_napi::unknown_to_json_value;

#[napi(object, object_from_js = false)]
pub struct JsExtraKeySync<'env> {
  pub removed: bool,
  pub value: Option<Unknown<'env>>,
}

#[napi(object, object_from_js = false)]
pub struct JsExtrasDelta<'env> {
  pub removed: Vec<String>,
  pub updated_keys: Vec<String>,
  pub updated_values: Vec<Unknown<'env>>,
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

  /// Lazily syncs a single key (or only acknowledges its current Rust version
  /// when `ack_only` is `true`, skipping N-API value conversion).
  pub(crate) fn sync_key<'env>(
    &mut self,
    env: &'env Env,
    extras: &Extras,
    key: JsString<'_>,
    ack_only: bool,
  ) -> napi::Result<Option<JsExtraKeySync<'env>>> {
    if self.is_in_sync(extras) {
      return Ok(None);
    }
    if extras.is_empty() && self.synced_keys.is_empty() {
      self.synced_version = Some(extras.version());
      return Ok(None);
    }

    let key_utf8 = key.into_utf8()?;
    let key_str = key_utf8.as_str()?;

    if let Some((value, entry_version)) = extras.get_entry(key_str) {
      if self.synced_keys.get(key_str) == Some(&entry_version) {
        return Ok(None);
      }
      self.synced_keys.insert(Atom::from(key_str), entry_version);
      if ack_only {
        return Ok(None);
      }
      let raw = unsafe { ToNapiValue::to_napi_value(env.raw(), value)? };
      return Ok(Some(JsExtraKeySync {
        removed: false,
        value: Some(unsafe { Unknown::from_raw_unchecked(env.raw(), raw) }),
      }));
    }

    if self.synced_keys.remove(key_str).is_some() && !ack_only {
      return Ok(Some(JsExtraKeySync {
        removed: true,
        value: None,
      }));
    }
    Ok(None)
  }

  /// Syncs all remaining out-of-date keys and marks this wrapper in sync with
  /// the current global [`Extras::version`].
  pub(crate) fn sync_all<'env>(
    &mut self,
    env: &'env Env,
    extras: &Extras,
  ) -> napi::Result<Option<JsExtrasDelta<'env>>> {
    if self.is_in_sync(extras) {
      return Ok(None);
    }
    if extras.is_empty() && self.synced_keys.is_empty() {
      self.synced_version = Some(extras.version());
      return Ok(None);
    }

    let removed: Vec<String> = self
      .synced_keys
      .keys()
      .filter(|key| !extras.contains_key(*key))
      .map(|key| key.as_str().to_owned())
      .collect();

    let mut updated_keys = Vec::new();
    let mut updated_values = Vec::new();
    for (key, value, entry_version) in extras.iter_with_version() {
      if self.synced_keys.get(key) != Some(&entry_version) {
        let raw = unsafe { ToNapiValue::to_napi_value(env.raw(), value)? };
        updated_keys.push(key.as_str().to_owned());
        updated_values.push(unsafe { Unknown::from_raw_unchecked(env.raw(), raw) });
      }
    }

    self.synced_version = Some(extras.version());
    self.synced_keys = extras.snapshot_versions();

    if removed.is_empty() && updated_keys.is_empty() {
      Ok(None)
    } else {
      Ok(Some(JsExtrasDelta {
        removed,
        updated_keys,
        updated_values,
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

  /// Applies pre-converted incremental changes into `extras` and updates this
  /// wrapper's sync versions accordingly.
  pub(crate) fn apply_commit_changes(
    &mut self,
    extras: &mut Extras,
    changes: Vec<(Atom, Option<serde_json::Value>)>,
  ) {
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
      }
    }
  }
}
