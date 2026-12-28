use napi::{
  Env, JsValue,
  bindgen_prelude::{
    Array, Either, FromNapiValue, JsObjectValue, Null, Object, ToNapiValue, TypeName, Unknown,
    ValidateNapiValue,
  },
  sys,
};
use napi_derive::napi;
use rspack_core::{AssetFileAttributes, Reflector};
use rspack_napi::unknown_to_json_value;
use rspack_napi_macros::field_names;
use rustc_hash::FxHashSet;

#[derive(Clone)]
#[napi(object)]
pub struct AssetInfoRelated {
  pub source_map: Option<Either<String, Null>>,
}

impl From<AssetInfoRelated> for rspack_core::AssetInfoRelated {
  fn from(i: AssetInfoRelated) -> Self {
    Self {
      source_map: match i.source_map {
        Some(either) => match either {
          Either::A(string) => Some(string),
          Either::B(_) => None,
        },
        None => None,
      },
    }
  }
}

#[napi(object)]
pub struct AssetTimestamps {
  /// Last access time in milliseconds since the Unix epoch.
  pub atime: f64,
  /// Last modification time in milliseconds since the Unix epoch.
  pub mtime: f64,
}

#[napi(object)]
#[field_names]
pub struct KnownAssetInfo {
  /// if the asset can be long term cached forever (contains a hash)
  pub immutable: Option<bool>,
  /// whether the asset is minimized
  pub minimized: Option<bool>,
  /// the value(s) of the full hash used for this asset
  pub fullhash: Option<Either<String, Vec<String>>>,
  /// the value(s) of the chunk hash used for this asset
  pub chunkhash: Option<Either<String, Vec<String>>>,
  /// the value(s) of the module hash used for this asset
  // pub modulehash:
  /// the value(s) of the content hash used for this asset
  pub contenthash: Option<Either<String, Vec<String>>>,
  /// when asset was created from a source file (potentially transformed), the original filename relative to compilation context
  pub source_filename: Option<String>,
  /// when asset was created from a source file (potentially transformed), it should be flagged as copied
  pub copied: Option<bool>,
  /// Permissions to apply to the emitted file.
  pub mode: Option<f64>,
  /// Access and modification times to apply to the emitted file.
  pub timestamps: Option<AssetTimestamps>,
  /// size in bytes, only set after asset has been emitted
  // pub size: f64,
  /// when asset is only used for development and doesn't count towards user-facing assets
  pub development: Option<bool>,
  /// when asset ships data for updating an existing application (HMR)
  pub hot_module_replacement: Option<bool>,
  /// when asset is javascript and an ESM
  pub javascript_module: Option<bool>,
  /// related object to other assets, keyed by type of relation (only points from parent to child)
  pub related: Option<AssetInfoRelated>,
  /// unused css local ident for the css chunk
  pub css_unused_idents: Option<Vec<String>>,
  /// whether this asset is over the size limit
  pub is_over_size_limit: Option<bool>,
  /// the asset type
  pub asset_type: Option<String>,
}

/// Webpack: AssetInfo = KnownAssetInfo & Record<string, any>
pub struct AssetInfo {
  known: KnownAssetInfo,
  extras: serde_json::Map<String, serde_json::Value>,
}

impl FromNapiValue for AssetInfo {
  unsafe fn from_napi_value(env: sys::napi_env, napi_val: sys::napi_value) -> napi::Result<Self> {
    unsafe {
      let known = KnownAssetInfo::from_napi_value(env, napi_val)?;
      // Check JS numbers before narrowing them to the filesystem types.
      if let Some(mode) = known.mode
        && (mode.fract() != 0.0 || !(0.0..=u16::MAX as f64).contains(&mode))
      {
        return Err(napi::Error::from_reason(
          "Asset mode must be an integer between 0 and 65535",
        ));
      }
      // The filesystem uses unsigned milliseconds and JS Date caps them at 1e8 days.
      if let Some(times) = &known.timestamps
        && ![times.atime, times.mtime]
          .into_iter()
          .all(|ms| (0.0..=8.64e15).contains(&ms))
      {
        return Err(napi::Error::from_reason(
          "Asset timestamps must be valid non-negative times in milliseconds",
        ));
      }
      let known_field_names = FxHashSet::from_iter(KnownAssetInfo::field_names());

      let mut extras = serde_json::Map::new();
      let object = Object::from_napi_value(env, napi_val)?;
      let names = Array::from_napi_value(env, object.get_property_names()?.raw())?;
      for index in 0..names.len() {
        if let Some(name) = names.get::<String>(index)?
          && !known_field_names.contains(&name)
        {
          let value = object.get_named_property::<Unknown>(&name)?;
          if let Some(json_value) = unknown_to_json_value(value)? {
            extras.insert(name, json_value);
          }
        }
      }

      Ok(Self { known, extras })
    }
  }
}

impl ToNapiValue for AssetInfo {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    unsafe {
      let napi_value = ToNapiValue::to_napi_value(env, val.known)?;
      let mut js_object = Object::from_napi_value(env, napi_value)?;
      for (key, value) in val.extras {
        js_object.set_named_property(&key, value)?;
      }
      Ok(napi_value)
    }
  }
}

impl TypeName for AssetInfo {
  fn type_name() -> &'static str {
    "AssetInfo"
  }
  fn value_type() -> napi::ValueType {
    napi::ValueType::Object
  }
}

impl ValidateNapiValue for AssetInfo {}

impl From<AssetInfo> for rspack_core::AssetInfo {
  fn from(js_value: AssetInfo) -> Self {
    let AssetInfo { known, extras } = js_value;

    let KnownAssetInfo {
      immutable,
      minimized,
      fullhash,
      chunkhash,
      contenthash,
      source_filename,
      copied,
      mode,
      timestamps,
      development,
      hot_module_replacement,
      javascript_module,
      related,
      css_unused_idents,
      is_over_size_limit,
      asset_type,
    } = known;

    let chunk_hash = chunkhash.map_or_default(|either| match either {
      Either::A(string) => FxHashSet::from_iter(vec![string]),
      Either::B(vec) => FxHashSet::from_iter(vec),
    });

    let full_hash = fullhash.map_or_default(|either| match either {
      Either::A(string) => FxHashSet::from_iter(vec![string]),
      Either::B(vec) => FxHashSet::from_iter(vec),
    });

    let content_hash = contenthash.map_or_default(|either| match either {
      Either::A(string) => FxHashSet::from_iter(vec![string]),
      Either::B(vec) => FxHashSet::from_iter(vec),
    });

    Self {
      immutable,
      minimized,
      chunk_hash,
      full_hash,
      content_hash,
      source_filename,
      copied,
      development,
      hot_module_replacement,
      javascript_module,
      related: related.map_or_default(Into::into),
      version: String::default(),
      css_unused_idents: css_unused_idents.map(|i| i.into_iter().map(Into::into).collect()),
      is_over_size_limit,
      asset_type: asset_type.map_or_default(Into::into),
      file_attributes: (mode.is_some() || timestamps.is_some()).then(|| {
        Box::new(AssetFileAttributes {
          mode: mode.map(|mode| mode as u16),
          permissions_required: mode.is_some(),
          timestamps: timestamps.map(|times| (times.atime as u64, times.mtime as u64)),
        })
      }),
      extras,
    }
  }
}

impl AssetInfo {
  pub fn from_jsobject(env: &Env, object: &Object) -> napi::Result<Self> {
    // Safety: The Env and Object should be valid NAPI value
    unsafe { FromNapiValue::from_napi_value(env.raw(), object.raw()) }
  }

  pub fn merge_into(self, original: &mut rspack_core::AssetInfo, replace_attributes: bool) {
    let remove_source_map = matches!(
      self.known.related,
      Some(AssetInfoRelated {
        source_map: Some(Either::B(_))
      })
    );
    let mut update: rspack_core::AssetInfo = self.into();
    // Object updates patch individual attributes. A callback supplies the
    // complete set, so omitted attributes must be cleared.
    if let Some(mut attrs) = update.file_attributes.take() {
      if let Some(old) = &original.file_attributes {
        if !replace_attributes {
          attrs.mode = attrs.mode.or(old.mode);
          attrs.timestamps = attrs.timestamps.or(old.timestamps);
        }
        // Keep copyPermissions best-effort when the mode is unchanged.
        if attrs.mode == old.mode {
          attrs.permissions_required = old.permissions_required;
        }
      }
      original.file_attributes = Some(attrs);
    } else if replace_attributes {
      original.file_attributes = None;
    }
    original.merge_another_asset(update);
    if remove_source_map {
      original.related.source_map = None;
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsAsset {
  pub name: String,
  #[napi(ts_type = "AssetInfo")]
  pub info: Reflector,
}

impl From<rspack_core::AssetInfoRelated> for AssetInfoRelated {
  fn from(related: rspack_core::AssetInfoRelated) -> Self {
    Self {
      source_map: related.source_map.map(Either::A),
    }
  }
}

impl From<rspack_core::AssetInfo> for AssetInfo {
  fn from(value: rspack_core::AssetInfo) -> Self {
    let rspack_core::AssetInfo {
      immutable,
      minimized,
      full_hash,
      chunk_hash,
      content_hash,
      source_filename,
      copied,
      development,
      hot_module_replacement,
      javascript_module,
      related,
      css_unused_idents,
      is_over_size_limit,
      asset_type,
      file_attributes,
      extras,
      ..
    } = value;

    Self {
      known: KnownAssetInfo {
        immutable,
        minimized,
        development,
        hot_module_replacement,
        related: Some(related.into()),
        chunkhash: Some(Either::B(chunk_hash.into_iter().collect())),
        fullhash: Some(Either::B(full_hash.into_iter().collect())),
        contenthash: Some(Either::B(content_hash.into_iter().collect())),
        source_filename,
        copied,
        mode: file_attributes
          .as_ref()
          .and_then(|attrs| attrs.mode)
          .map(f64::from),
        timestamps: file_attributes
          .and_then(|attrs| attrs.timestamps)
          .map(|(atime, mtime)| AssetTimestamps {
            atime: atime as f64,
            mtime: mtime as f64,
          }),
        javascript_module,
        css_unused_idents: css_unused_idents.map(|i| i.into_iter().map(String::from).collect()),
        is_over_size_limit,
        asset_type: Some(asset_type.to_string()),
      },
      extras,
    }
  }
}

#[napi(object)]
pub struct JsAssetEmittedArgs {
  pub filename: String,
  pub output_path: String,
  pub target_path: String,
}
