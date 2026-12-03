//! package.json definitions
//!
//! Code related to export field are copied from [Parcel's resolver](https://github.com/parcel-bundler/parcel/blob/v2/packages/utils/node-resolver-rs/src/package_json.rs)

use std::{
  fmt::{Debug, Formatter},
  marker::PhantomData,
  path::{Path, PathBuf},
  sync::OnceLock,
};

use camino::Utf8Path;
use cow_utils::CowUtils;
use rspack_paths::InternedPath;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use simd_json::{
  BorrowedValue, Error as SimdParseError, ObjectHasher,
  borrowed::{Object, Value},
  prelude::*,
  serde::from_slice,
  to_borrowed_value,
};

use crate::{ResolveError, path::PathUtil};

pub type JSONMap<'a> = simd_json::borrowed::Object<'a>;

pub use simd_json::BorrowedValue as JSONValue;
#[cfg(feature = "package_json_raw_json_api")]
use simd_json::serde::from_refborrowed_value;

#[cfg(feature = "package_json_raw_json_api")]
use super::PackageJsonData;
use crate::package_json::{ModuleType, SideEffects};

/// Top-level `package.json` fields the resolver never reads. They are skipped
/// while deserializing so their (often large) sub-trees are never built into the
/// retained DOM. This is the same set the `package_json_raw_json_api` path used
/// to strip after parsing — only now they are never allocated in the first place.
const SKIPPED_FIELDS: [&str; 7] = [
  "dependencies",
  "devDependencies",
  "peerDependencies",
  "optionalDependencies",
  "scripts",
  "description",
  "keywords",
];

/// A `package.json` object with [`SKIPPED_FIELDS`] dropped during deserialization.
/// Built exactly like simd-json's own object visitor (borrowed keys + values),
/// only short-circuiting the skipped keys to `IgnoredAny` so their values are
/// drained without allocating any container.
struct FilteredObject<'a>(Object<'a>);

impl<'de> Deserialize<'de> for FilteredObject<'de> {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    struct ObjectVisitor;

    impl<'de> Visitor<'de> for ObjectVisitor {
      type Value = FilteredObject<'de>;

      fn expecting(&self, formatter: &mut Formatter) -> std::fmt::Result {
        formatter.write_str("a package.json object")
      }

      fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let size = map.size_hint().unwrap_or_default();
        let mut object = Object::with_capacity_and_hasher(size, ObjectHasher::default());
        while let Some(key) = map.next_key::<&str>()? {
          if SKIPPED_FIELDS.contains(&key) {
            map.next_value::<IgnoredAny>()?;
          } else {
            object.insert(key.into(), map.next_value::<Value>()?);
          }
        }
        Ok(FilteredObject(object))
      }
    }

    deserializer.deserialize_map(ObjectVisitor)
  }
}

/// Whether the first non-whitespace byte is `{`, i.e. the JSON root is an object.
fn is_object_root(buf: &[u8]) -> bool {
  buf.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
}

pub struct JSONCell {
  value: BorrowedValue<'static>,
  buf: Vec<u8>,
  _invariant: PhantomData<&'static str>,
}

impl JSONCell {
  pub fn try_new(mut buf: Vec<u8>) -> Result<Self, SimdParseError> {
    // Every real package.json is a JSON object; parse those field-by-field so the
    // skipped fields never allocate. Non-object roots keep the generic parse so
    // behavior (e.g. an empty `PackageJson` for a malformed file) is unchanged.
    let value = if is_object_root(&buf) {
      Value::Object(Box::new(from_slice::<FilteredObject>(&mut buf)?.0))
    } else {
      to_borrowed_value(&mut buf)?
    };

    // SAFETY: `value` only borrows from `buf`, which is moved into and owned by the
    // returned `JSONCell`, so the borrowed data outlives every `borrow_dependent`.
    let value = unsafe { std::mem::transmute::<BorrowedValue<'_>, BorrowedValue<'static>>(value) };

    Ok(Self {
      value,
      buf,
      _invariant: PhantomData,
    })
  }

  pub fn borrow_dependent(&self) -> &JSONValue<'_> {
    &self.value
  }
}

impl Debug for JSONCell {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    let str = String::from_utf8_lossy(&self.buf);
    f.write_fmt(format_args!("JSONCell({str})"))
  }
}

impl Default for JSONCell {
  fn default() -> Self {
    Self {
      value: JSONValue::Static(StaticNode::Null),
      buf: Vec::new(),
      _invariant: PhantomData,
    }
  }
}

/// Deserialized package.json
#[derive(Debug)]
pub struct PackageJson {
  /// Path to `package.json`. Contains the `package.json` filename.
  ///
  /// Stored interned: dependency tracking registers the file on every
  /// resolution that walks through its directory, so a handle turns that into a
  /// refcount bump instead of a rehash and re-intern.
  pub path: InternedPath,

  /// Realpath to `package.json`. Contains the `package.json` filename.
  pub realpath: PathBuf,

  /// The "name" field defines your package's name.
  /// The "name" field can be used in addition to the "exports" field to self-reference a package using its name.
  ///
  /// <https://nodejs.org/api/packages.html#name>
  pub name: Option<String>,

  /// The "type" field.
  ///
  /// <https://nodejs.org/api/packages.html#type>
  pub r#type: Option<ModuleType>,

  /// The "sideEffects" field.
  ///
  /// <https://webpack.js.org/guides/tree-shaking>
  pub side_effects: Option<SideEffects>,

  raw_json: std::sync::Arc<JSONCell>,
  default_exports_shape: OnceLock<ExportsShape>,

  #[cfg(feature = "package_json_raw_json_api")]
  data: std::sync::OnceLock<std::sync::Arc<PackageJsonData>>,
}

/// Classifies only the top-level object. Targets and conditions are evaluated per request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportsShape {
  Main,
  Subpaths,
  MixedKeys,
}

impl ExportsShape {
  pub(crate) fn of(exports: &JSONValue<'_>) -> Self {
    let JSONValue::Object(keys) = exports else {
      return Self::Main;
    };
    let mut has_prefixed_key = false;
    let mut has_unprefixed_key = false;
    let mut has_subpath = false;
    for key in keys.keys() {
      match key.as_bytes() {
        [b'.'] | [b'.', b'/', ..] | [b'#', ..] => {
          has_prefixed_key = true;
          has_subpath = true;
        }
        // Preserve the historical root fallback for keys such as ".legacy".
        [b'.', ..] => has_prefixed_key = true,
        _ => has_unprefixed_key = true,
      }
      if has_prefixed_key && has_unprefixed_key {
        return Self::MixedKeys;
      }
    }
    if has_subpath {
      Self::Subpaths
    } else {
      Self::Main
    }
  }
}

const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
#[derive(Debug, PartialEq, Eq)]
pub struct ParseError {
  pub(crate) message: String,
  pub(crate) index: usize,
}

impl ParseError {
  pub fn index(&self) -> usize {
    self.index
  }
  pub fn error(&self) -> &str {
    &self.message
  }
}

impl From<SimdParseError> for ParseError {
  fn from(value: SimdParseError) -> Self {
    Self {
      index: value.index(),
      message: format!("{:?}", value.error())
        .cow_to_lowercase()
        .into_owned(),
    }
  }
}

impl PackageJson {
  /// # Panics
  /// # Errors
  pub(crate) fn parse(path: PathBuf, realpath: PathBuf, json: Vec<u8>) -> Result<Self, ParseError> {
    if json.starts_with(&BOM) {
      return Err(ParseError {
        message: "BOM character found".to_string(),
        index: 0,
      });
    }

    let json_cell = JSONCell::try_new(json).map_err(ParseError::from)?;

    let json_object = json_cell.borrow_dependent().as_object();
    let name = json_object
      .and_then(|object| object.get("name"))
      .and_then(|field| field.as_str())
      .map(ToString::to_string);
    let r#type = json_object
      .and_then(|object| object.get("type"))
      .and_then(|field| field.as_str())
      .and_then(|field| field.try_into().ok());
    let side_effects = json_object
      .and_then(|object| object.get("sideEffects"))
      .and_then(|field| SideEffects::try_from(field).ok());
    Ok(Self {
      path: InternedPath::new(&path),
      realpath,
      name,
      r#type,
      side_effects,
      raw_json: std::sync::Arc::new(json_cell),
      default_exports_shape: OnceLock::new(),
      #[cfg(feature = "package_json_raw_json_api")]
      data: std::sync::OnceLock::new(),
    })
  }

  /// Raw `serde_json` mirror of a parsed package.json object.
  #[cfg(feature = "package_json_raw_json_api")]
  fn serde_json_from(value: &JSONMap) -> std::sync::Arc<serde_json::Value> {
    let mut json_map = serde_json::value::Map::with_capacity(9);

    for (key, value) in value {
      if let Ok(v) = from_refborrowed_value(value) {
        json_map.insert(key.to_string(), v);
      }
    }
    std::sync::Arc::new(serde_json::Value::Object(json_map))
  }

  fn get_value_by_paths<'a>(fields: &'a JSONMap, paths: &[String]) -> Option<&'a JSONValue<'a>> {
    if paths.is_empty() {
      return None;
    }

    let mut value = fields.get(paths[0].as_str())?;
    for key in paths.iter().skip(1) {
      value = value.as_object().and_then(|o| o.get(key.as_str()))?;
    }
    Some(value)
  }

  /// Raw serde json value of `package.json`.
  ///
  /// This is currently used in Rspack for:
  /// * getting the `sideEffects` field
  /// * query in <https://www.rspack.dev/config/module.html#ruledescriptiondata> - search on GitHub indicates query on the `type` field.
  ///
  /// To reduce overall memory consumption, large fields that useless for pragmatic use are removed.
  /// They are: `description`, `keywords`, `scripts`,
  /// `dependencies` and `devDependencies`, `peerDependencies`, `optionalDependencies`.
  #[cfg(feature = "package_json_raw_json_api")]
  pub fn raw_json(&self) -> &std::sync::Arc<serde_json::Value> {
    self
      .data
      .get_or_init(|| {
        let json = self.raw_json.borrow_dependent().as_object().map_or_else(
          || std::sync::Arc::new(serde_json::Value::Null),
          Self::serde_json_from,
        );
        std::sync::Arc::new(PackageJsonData::from_json(json))
      })
      .json()
  }

  /// Metadata that can outlive the resolver cache without retaining its input buffer.
  #[cfg(feature = "package_json_raw_json_api")]
  pub fn description_data(&self) -> &std::sync::Arc<PackageJsonData> {
    self.data.get_or_init(|| {
      std::sync::Arc::new(self.raw_json.borrow_dependent().as_object().map_or_else(
        || PackageJsonData::from_json(std::sync::Arc::new(serde_json::Value::Null)),
        PackageJsonData::from_object,
      ))
    })
  }

  /// Reads and caches the selected top-level field without materializing other fields.
  /// An empty path returns the same complete value as [`Self::raw_json`].
  #[cfg(feature = "package_json_raw_json_api")]
  pub fn raw_json_at<'a>(
    &self,
    path: impl IntoIterator<Item = &'a str>,
  ) -> Option<std::borrow::Cow<'_, serde_json::Value>> {
    self
      .description_data()
      .get(path)
      .map(std::borrow::Cow::Borrowed)
  }

  /// Directory to `package.json`
  ///
  /// # Panics
  ///
  /// * When the package.json path is misconfigured.
  pub fn directory(&self) -> &Path {
    debug_assert!(
      self
        .realpath
        .file_name()
        .is_some_and(|x| x == "package.json")
    );
    self
      .realpath
      .parent()
      .expect("package.json path must have a parent")
  }

  /// The "main" field defines the entry point of a package when imported by name via a node_modules lookup. Its value is a path.
  ///
  /// When a package has an "exports" field, this will take precedence over the "main" field when importing the package by name.
  ///
  /// Values are dynamically retrieved from [ResolveOptions::main_fields].
  ///
  /// <https://nodejs.org/api/packages.html#main>
  pub(crate) fn main_fields<'a>(
    &'a self,
    main_fields: &'a [String],
  ) -> impl Iterator<Item = &'a str> + 'a {
    main_fields.iter().filter_map(|main_field| {
      self
        .raw_json
        .borrow_dependent()
        .get_str(main_field.as_str())
    })
  }

  /// The "exports" field allows defining the entry points of a package when imported by name loaded either via a node_modules lookup or a self-reference to its own name.
  ///
  /// <https://nodejs.org/api/packages.html#exports>
  pub(crate) fn exports_fields<'a>(
    &'a self,
    exports_fields: &'a [Vec<String>],
  ) -> impl Iterator<Item = (&'a JSONValue<'a>, ExportsShape)> + 'a {
    exports_fields.iter().filter_map(|object_path| {
      let json_object = self.raw_json.borrow_dependent().as_object()?;
      let exports = Self::get_value_by_paths(json_object, object_path)?;
      // Cache the standard projection on the exact package.json snapshot.
      let shape = match object_path.as_slice() {
        [field] if field == "exports" => *self
          .default_exports_shape
          .get_or_init(|| ExportsShape::of(exports)),
        _ => ExportsShape::of(exports),
      };
      Some((exports, shape))
    })
  }

  /// In addition to the "exports" field, there is a package "imports" field to create private mappings that only apply to import specifiers from within the package itself.
  ///
  /// <https://nodejs.org/api/packages.html#subpath-imports>
  pub(crate) fn imports_fields<'a>(
    &'a self,
    imports_fields: &'a [Vec<String>],
  ) -> impl Iterator<Item = &'a JSONMap<'a>> + 'a {
    imports_fields.iter().filter_map(|object_path| {
      self
        .raw_json
        .borrow_dependent()
        .as_object()
        .and_then(|json_object| Self::get_value_by_paths(json_object, object_path))
        .and_then(|value| value.as_object())
    })
  }

  /// The "browser" field is provided by a module author as a hint to javascript bundlers or component tools when packaging modules for client side use.
  /// Multiple values are configured by [ResolveOptions::alias_fields].
  ///
  /// <https://github.com/defunctzombie/package-browser-field-spec>
  fn browser_fields<'a>(
    &'a self,
    alias_fields: &'a [Vec<String>],
  ) -> impl Iterator<Item = &'a JSONMap<'a>> + 'a {
    alias_fields.iter().filter_map(|object_path| {
      self
        .raw_json
        .borrow_dependent()
        .as_object()
        .and_then(|json_object| Self::get_value_by_paths(json_object, object_path))
        // Only object is valid, all other types are invalid
        // https://github.com/webpack/enhanced-resolve/blob/3a28f47788de794d9da4d1702a3a583d8422cd48/lib/AliasFieldPlugin.js#L44-L52
        .and_then(|value| value.as_object())
    })
  }

  /// Resolve the request string for this package.json by looking at the `browser` field.
  ///
  /// # Errors
  ///
  /// * Returns [ResolveError::Ignored] for `"path": false` in `browser` field.
  pub(crate) fn resolve_browser_field<'a>(
    &'a self,
    path: &Utf8Path,
    request: Option<&str>,
    alias_fields: &'a [Vec<String>],
  ) -> Result<Option<&'a str>, ResolveError> {
    for object in self.browser_fields(alias_fields) {
      if let Some(request) = request {
        if let Some(value) = object.get(request) {
          return Self::alias_value(path, value);
        }
      } else {
        let dir = Utf8Path::from_path(
          self
            .path
            .parent()
            .expect("package.json path must have a parent"),
        )
        .expect("path should be UTF-8");
        for (key, value) in object {
          let joined = dir.normalize_with(key.to_string());
          if joined == path {
            return Self::alias_value(path, value);
          }
        }
      }
    }
    Ok(None)
  }

  fn alias_value<'a>(
    key: &Utf8Path,
    value: &'a JSONValue,
  ) -> Result<Option<&'a str>, ResolveError> {
    match value {
      JSONValue::String(value) => Ok(Some(value)),
      JSONValue::Static(sn) => {
        if matches!(sn.as_bool(), Some(false)) {
          Err(ResolveError::Ignored(key.as_std_path().to_path_buf()))
        } else {
          Ok(None)
        }
      }
      _ => Ok(None),
    }
  }
}

impl<'a> TryFrom<&'a JSONValue<'a>> for SideEffects {
  type Error = &'static str;
  fn try_from(value: &'a JSONValue<'a>) -> Result<Self, Self::Error> {
    match value {
      Value::Static(StaticNode::Bool(b)) => Ok(Self::Bool(*b)),
      Value::String(str) => Ok(Self::String(str.to_string())),
      Value::Array(arr) => {
        let mut vec = Vec::with_capacity(arr.len());
        for item in arr.iter() {
          if let Value::String(s) = item {
            vec.push(s.to_string());
          } else {
            return Err("Invalid sideEffects array item, expected string");
          }
        }
        Ok(Self::Array(vec))
      }
      _ => Err("Invalid sideEffects value, expected bool, string or array of strings"),
    }
  }
}
