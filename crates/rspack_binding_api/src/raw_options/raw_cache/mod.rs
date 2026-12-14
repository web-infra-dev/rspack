mod raw_storage;

use std::num::NonZeroU32;

use napi::{
  Either,
  bindgen_prelude::{FromNapiValue, JsObjectValue, Object, TypeName, ValidateNapiValue},
};
use napi_derive::napi;
use raw_storage::RawStorageOptions;
use rspack_core::{CacheOptions, CachePasses, MemoryCacheGenerations, PersistentCacheOptions};

// The JS adapter encodes Infinity as an omitted field. Only persistent caches allow zero.
fn normalize_memory_cache_generations(value: Option<u32>) -> Option<MemoryCacheGenerations> {
  match value {
    Some(value) => NonZeroU32::new(value).map(MemoryCacheGenerations::Finite),
    None => Some(MemoryCacheGenerations::Unlimited),
  }
}

#[derive(Debug)]
#[napi(object)]
pub struct RawCachePasses {
  pub code_generation: bool,
  pub module: bool,
  pub devtool: bool,
  pub loader: bool,
  pub minimize: bool,
  pub resolver: bool,
}

impl From<RawCachePasses> for CachePasses {
  fn from(value: RawCachePasses) -> Self {
    Self {
      code_generation: value.code_generation,
      module: value.module,
      devtool: value.devtool,
      loader: value.loader,
      minimize: value.minimize,
      resolver: value.resolver,
    }
  }
}

#[derive(Debug)]
#[napi(object)]
pub struct RawCacheOptionsPersistent {
  pub passes: RawCachePasses,
  pub build_dependencies: Option<Vec<String>>,
  pub version: Option<String>,
  pub max_age: u32,
  pub max_memory_generations: Option<u32>,
  pub storage: Option<RawStorageOptions>,
  pub portable: Option<bool>,
  pub readonly: Option<bool>,
}

impl TryFrom<RawCacheOptionsPersistent> for PersistentCacheOptions {
  type Error = rspack_error::Error;

  fn try_from(value: RawCacheOptionsPersistent) -> rspack_error::Result<Self> {
    let storage = value.storage.unwrap_or_default().normalize()?;
    Ok(Self {
      passes: value.passes.into(),
      build_dependencies: value
        .build_dependencies
        .unwrap_or_default()
        .into_iter()
        .map(Into::into)
        .collect(),
      version: value.version.unwrap_or_default(),
      storage,
      portable: value.portable.unwrap_or_default(),
      readonly: value.readonly.unwrap_or_default(),
      max_age: value.max_age.into(),
      max_memory_generations: normalize_memory_cache_generations(value.max_memory_generations),
    })
  }
}

#[derive(Debug)]
#[napi(object)]
pub struct RawCacheOptionsMemory {
  pub passes: RawCachePasses,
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
    Either::A(false) => CacheOptions::Disabled,
    Either::A(true) => {
      return Err(rspack_error::error!(
        "Expected normalized memory cache options for `cache: true`"
      ));
    }
    Either::B(options) => match options {
      InnerCacheOptions::Persistent(options) => CacheOptions::Persistent(options.try_into()?),
      InnerCacheOptions::Memory(options) => CacheOptions::Memory {
        passes: options.passes.into(),
        max_generations: normalize_memory_cache_generations(options.max_generations).ok_or_else(
          || rspack_error::error!("`cache.maxGenerations` must be a positive integer or Infinity"),
        )?,
      },
    },
  })
}
