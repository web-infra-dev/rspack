mod raw_storage;

use std::collections::{BTreeMap, HashMap};

use napi::{
  Either,
  bindgen_prelude::{FromNapiValue, JsObjectValue, Object, TypeName, ValidateNapiValue},
};
use napi_derive::napi;
use raw_storage::RawStorageOptions;
use rspack_core::{CacheOptions, PersistentCacheOptions, PortableCacheOptions};
use rspack_paths::{Utf8PathBuf, validate_root_name};

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawPortableCacheOptions {
  pub roots: Option<HashMap<String, String>>,
}

impl TryFrom<RawPortableCacheOptions> for PortableCacheOptions {
  type Error = rspack_error::Error;

  fn try_from(value: RawPortableCacheOptions) -> rspack_error::Result<Self> {
    let mut roots = BTreeMap::new();
    for (name, path) in value.roots.unwrap_or_default() {
      if !validate_root_name(&name) {
        return Err(rspack_error::error!(
          "Invalid Rspack configuration: \"cache.portable.roots\" root name {name:?} must be non-empty and cannot contain NUL bytes, \"/\", \"\\\\\", \"<\", or \">\".",
        ));
      }
      let root_path = Utf8PathBuf::from(path);
      if !root_path.is_absolute() {
        return Err(rspack_error::error!(
          "Invalid Rspack configuration: \"cache.portable.roots[{name:?}]\" must be an absolute path, get {root_path:?}.",
        ));
      }
      roots.insert(name, root_path);
    }
    Ok(Self::Enabled { roots })
  }
}

#[derive(Debug)]
#[napi(object)]
pub struct RawCacheOptionsPersistent {
  pub build_dependencies: Option<Vec<String>>,
  pub version: Option<String>,
  pub max_age: u32,
  pub max_memory_generations: Option<u32>,
  pub storage: Option<RawStorageOptions>,
  pub portable: Option<Either<bool, RawPortableCacheOptions>>,
  pub readonly: Option<bool>,
}

impl TryFrom<RawCacheOptionsPersistent> for PersistentCacheOptions {
  type Error = rspack_error::Error;

  fn try_from(value: RawCacheOptionsPersistent) -> rspack_error::Result<Self> {
    let storage = value.storage.unwrap_or_default().normalize()?;
    let portable = match value.portable {
      None | Some(Either::A(false)) => PortableCacheOptions::Disabled,
      Some(Either::A(true)) => PortableCacheOptions::Enabled {
        roots: BTreeMap::new(),
      },
      Some(Either::B(portable)) => portable.try_into()?,
    };
    Ok(Self {
      build_dependencies: value
        .build_dependencies
        .unwrap_or_default()
        .into_iter()
        .map(Into::into)
        .collect(),
      version: value.version.unwrap_or_default(),
      storage,
      portable,
      readonly: value.readonly.unwrap_or_default(),
      max_age: value.max_age.into(),
      max_memory_generations: value.max_memory_generations.into(),
    })
  }
}

#[derive(Debug)]
#[napi(object)]
pub struct RawCacheOptionsMemory {
  pub max_generations: Option<u32>,
}

#[derive(Debug)]
pub enum InnerCacheOptions {
  Memory(RawCacheOptionsMemory),
  Persistent(RawCacheOptionsPersistent),
}

impl TypeName for InnerCacheOptions {
  fn type_name() -> &'static str {
    "InnerCacheOptions"
  }

  fn value_type() -> napi::ValueType {
    napi::ValueType::Object
  }
}

impl ValidateNapiValue for InnerCacheOptions {}

impl FromNapiValue for InnerCacheOptions {
  unsafe fn from_napi_value(
    env: napi::sys::napi_env,
    napi_val: napi::sys::napi_value,
  ) -> napi::Result<Self> {
    unsafe {
      let o = Object::from_napi_value(env, napi_val)?;
      let t = o.get_named_property::<String>("type")?;

      let v = match &*t {
        "persistent" => {
          let o = RawCacheOptionsPersistent::from_napi_value(env, napi_val)?;
          Self::Persistent(o)
        }
        "memory" => {
          let o = RawCacheOptionsMemory::from_napi_value(env, napi_val)?;
          Self::Memory(o)
        }
        _ => {
          return Err(napi::Error::from_reason(format!(
            "Unexpected cache type: {t}, expected 'persistent' or 'memory'"
          )));
        }
      };

      Ok(v)
    }
  }
}

pub type RawCacheOptions = Either<bool, InnerCacheOptions>;

pub fn normalize_raw_cache(options: RawCacheOptions) -> rspack_error::Result<CacheOptions> {
  Ok(match options {
    Either::A(options) => {
      if options {
        CacheOptions::Memory { max_generations: 1 }
      } else {
        CacheOptions::Disabled
      }
    }
    Either::B(options) => match options {
      InnerCacheOptions::Persistent(options) => CacheOptions::Persistent(options.try_into()?),
      InnerCacheOptions::Memory(options) => CacheOptions::Memory {
        max_generations: options.max_generations.unwrap_or(1),
      },
    },
  })
}
