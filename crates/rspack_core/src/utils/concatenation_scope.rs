use std::sync::{Arc, LazyLock};

use anymap::CloneAny;
use rspack_cacheable::{
  cacheable,
  with::{AsCacheable, AsMap, AsOption, AsPreset, AsVec},
};
use rspack_collections::IdentifierIndexMap;
use rspack_intern::Atom;
use rspack_util::{fx_hash::FxIndexMap, itoa, json_stringify_str_array};
use rustc_hash::FxHashMap as HashMap;
use smallvec::SmallVec;

use crate::{
  ModuleIdentifier,
  concatenated_module::{ConcatenatedImportMap, ConcatenatedModuleInfo, ModuleInfo},
};

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn hex_encode(input: &str) -> String {
  let input = input.as_bytes();
  let mut output = String::with_capacity(input.len() * 2);
  // SAFETY: only ASCII hex digits are appended to the byte vector.
  let output = unsafe { output.as_mut_vec() };
  for &byte in input {
    output.push(HEX_DIGITS[(byte >> 4) as usize]);
    output.push(HEX_DIGITS[(byte & 0x0f) as usize]);
  }
  // SAFETY: every pushed byte is an ASCII hex digit.
  unsafe { String::from_utf8_unchecked(std::mem::take(output)) }
}

#[inline]
fn hex_decode(input: &str) -> Option<SmallVec<[u8; 64]>> {
  let (pairs, remainder) = input.as_bytes().as_chunks::<2>();
  if !remainder.is_empty() {
    return None;
  }
  // Keep short export paths on the stack and allocate only for longer paths.
  let mut output = SmallVec::from_elem(0, pairs.len());
  for (byte, &[high, low]) in output.iter_mut().zip(pairs) {
    *byte = (hex_nibble(high)? << 4) | hex_nibble(low)?;
  }
  Some(output)
}

#[inline]
fn hex_nibble(byte: u8) -> Option<u8> {
  match byte {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    b'A'..=b'F' => Some(byte - b'A' + 10),
    _ => None,
  }
}

pub static DEFAULT_EXPORT_ATOM: LazyLock<Atom> = LazyLock::new(|| "__rspack_default_export".into());
pub const NAMESPACE_OBJECT_EXPORT: &str = "__rspack_ns_object";
pub const DEFAULT_EXPORT: &str = "__rspack_default_export";
const MODULE_REFERENCE_PREFIX: &str = "__rspack_module_ref";
const MODULE_REFERENCE_PROPERTY_ACCESS_SUFFIX: &str = "._";

/// Flags used when encoding a borrowed export path.
#[derive(Default, Debug, Clone, Copy)]
pub struct ModuleReferenceFlags {
  pub call: bool,
  pub direct_import: bool,
  pub this_free: bool,
  pub deferred_import: bool,
  pub asi_safe: Option<bool>,
}

/// Owned reference data decoded from an identifier or retained for ESM library linking.
#[cacheable]
#[derive(Default, Debug, Clone)]
pub struct ModuleReferenceOptions {
  #[cacheable(with=AsVec<AsPreset>)]
  pub ids: Vec<Atom>,
  pub call: bool,
  pub direct_import: bool,
  pub this_free: bool,
  pub deferred_import: bool,
  pub asi_safe: Option<bool>,
  pub index: usize,
}

/// Cacheable mutations produced while generating a module with a
/// [`ConcatenationScope`]. The ESM library plugin opts into collecting this
/// output because it consumes the mutations after the module codegen pass.
#[cacheable]
#[derive(Debug, Default)]
pub struct CodeGenerationDataConcatenationScopeOutput {
  #[cacheable(with=AsOption<AsPreset>)]
  namespace_export_symbol: Option<Atom>,
  #[cacheable(with=AsOption<AsMap<AsPreset, AsCacheable>>)]
  export_map: Option<HashMap<Atom, String>>,
  #[cacheable(with=AsOption<AsMap<AsPreset, AsCacheable>>)]
  raw_export_map: Option<HashMap<Atom, String>>,
  #[cacheable(with=AsOption<AsMap<AsCacheable, AsCacheable>>)]
  import_map: ConcatenatedImportMap,
  #[cacheable(with=AsMap<AsCacheable, AsMap<AsCacheable, AsCacheable>>)]
  refs: IdentifierIndexMap<FxIndexMap<String, ModuleReferenceOptions>>,
}

impl CodeGenerationDataConcatenationScopeOutput {
  pub fn apply_to(&self, current_module: &mut ConcatenatedModuleInfo) {
    current_module
      .namespace_export_symbol
      .clone_from(&self.namespace_export_symbol);
    current_module.export_map.clone_from(&self.export_map);
    current_module
      .raw_export_map
      .clone_from(&self.raw_export_map);
    current_module.import_map.clone_from(&self.import_map);
  }

  pub fn refs(&self) -> &IdentifierIndexMap<FxIndexMap<String, ModuleReferenceOptions>> {
    &self.refs
  }
}

#[derive(Debug, Clone)]
pub struct ConcatenationScope {
  pub concat_module_id: ModuleIdentifier,
  pub current_module: ConcatenatedModuleInfo,
  pub modules_map: Arc<IdentifierIndexMap<ModuleInfo>>,
  pub data: anymap::Map<dyn CloneAny + Send + Sync>,
  pub refs: IdentifierIndexMap<FxIndexMap<String, ModuleReferenceOptions>>,
  collect_codegen_data: bool,
}

#[allow(unused)]
impl ConcatenationScope {
  pub fn new(
    concat_module_id: ModuleIdentifier,
    modules_map: Arc<IdentifierIndexMap<ModuleInfo>>,
    current_module: ConcatenatedModuleInfo,
  ) -> Self {
    ConcatenationScope {
      concat_module_id,
      current_module,
      modules_map,
      data: Default::default(),
      refs: IdentifierIndexMap::default(),
      collect_codegen_data: false,
    }
  }

  /// Persist the codegen mutations that are consumed after module code
  /// generation. This is opt-in so regular module concatenation does not pay
  /// the collection or cache-storage cost.
  pub fn enable_codegen_data_collection(&mut self) {
    self.collect_codegen_data = true;
  }

  pub fn is_codegen_data_collection_enabled(&self) -> bool {
    self.collect_codegen_data
  }

  pub(crate) fn take_codegen_data_output(&mut self) -> CodeGenerationDataConcatenationScopeOutput {
    assert!(self.collect_codegen_data);
    CodeGenerationDataConcatenationScopeOutput {
      namespace_export_symbol: self.current_module.namespace_export_symbol.take(),
      export_map: self.current_module.export_map.take(),
      raw_export_map: self.current_module.raw_export_map.take(),
      import_map: self.current_module.import_map.take(),
      refs: std::mem::take(&mut self.refs),
    }
  }

  pub fn is_module_in_scope(&self, module: &ModuleIdentifier) -> bool {
    self.modules_map.contains_key(module)
  }

  /**
  export { symbol as export_name }
  */
  pub fn register_export(&mut self, export_name: Atom, symbol: String) {
    let export_map = self.current_module.export_map.get_or_insert_default();
    export_map.insert(export_name, symbol);
  }

  pub fn register_raw_export(&mut self, export_name: Atom, symbol: String) {
    let raw_export_map = self.current_module.raw_export_map.get_or_insert_default();
    raw_export_map.insert(export_name, symbol);
  }

  pub fn register_namespace_import(
    &mut self,
    import_source: String,
    attributes: Option<String>,
    import_symbol: Atom,
  ) -> &Atom {
    let raw_import_map = self.current_module.import_map.get_or_insert_default();
    let entry = raw_import_map
      .entry((import_source, attributes))
      .or_default();

    if entry.namespace.is_none() {
      entry.namespace = Some(import_symbol)
    }

    entry
      .namespace
      .as_ref()
      .expect("should have namespace symbol")
  }

  pub fn register_import(
    &mut self,
    import_source: String,
    attributes: Option<String>,
    import_symbol: Option<Atom>,
  ) {
    let raw_import_map = self.current_module.import_map.get_or_insert_default();
    let entry = raw_import_map
      .entry((import_source, attributes))
      .or_default();

    let Some(import_symbol) = import_symbol else {
      return;
    };

    entry.specifiers.insert(import_symbol);
  }

  pub fn register_namespace_export(&mut self, symbol: &str) {
    self.current_module.namespace_export_symbol = Some(symbol.into());
  }

  /// An empty export path refers to the module's namespace object.
  pub fn create_module_reference(
    &mut self,
    module: &ModuleIdentifier,
    ids: &[Atom],
    flags: ModuleReferenceFlags,
  ) -> String {
    let ModuleReferenceFlags {
      call,
      direct_import,
      this_free,
      deferred_import,
      asi_safe,
    } = flags;
    let info = self
      .modules_map
      .get(module)
      .expect("should have module info");

    let export_data = if !ids.is_empty() {
      hex_encode(&json_stringify_str_array(ids))
    } else {
      "ns".to_string()
    };

    let mut index_buffer = itoa::Buffer::new();
    let index_str = index_buffer.format(info.index());
    let mut module_ref = String::with_capacity(index_str.len() + export_data.len() + 64);
    module_ref.push_str("__rspack_module_ref");
    module_ref.push_str(index_str);
    module_ref.push('_');
    module_ref.push_str(&export_data);
    if call {
      module_ref.push_str("_call");
    }
    if direct_import {
      module_ref.push_str("_directImport");
    }
    if this_free {
      module_ref.push_str("_thisFree");
    }
    if deferred_import {
      module_ref.push_str("_deferredImport");
    }
    if let Some(asi_safe) = asi_safe {
      module_ref.push_str(if asi_safe { "_asiSafe1" } else { "_asiSafe0" });
    }
    module_ref.push_str("__._");
    // Regular concatenation decodes references from the generated identifiers.
    // Only the ESM library linker needs the reference map.
    if self.collect_codegen_data {
      self.refs.entry(*module).or_default().insert(
        module_ref.clone(),
        ModuleReferenceOptions {
          ids: ids.to_vec(),
          call,
          direct_import,
          this_free,
          deferred_import,
          asi_safe,
          ..Default::default()
        },
      );
    }

    module_ref
  }

  pub fn match_module_reference(name: &str) -> Option<ModuleReferenceOptions> {
    let name = name
      .strip_suffix(MODULE_REFERENCE_PROPERTY_ACCESS_SUFFIX)
      .unwrap_or(name);
    let encoded = name
      .strip_prefix(MODULE_REFERENCE_PREFIX)?
      .strip_suffix("__")?;
    let (index, encoded) = encoded.split_once('_')?;
    let index = index.parse().ok()?;

    let export_data_len = encoded.find('_').unwrap_or(encoded.len());
    let (export_data, mut flags) = encoded.split_at(export_data_len);
    let ids = if export_data == "ns" {
      vec![]
    } else {
      serde_json::from_slice(&hex_decode(export_data)?).ok()?
    };

    let call = if let Some(stripped) = flags.strip_prefix("_call") {
      flags = stripped;
      true
    } else {
      false
    };
    let direct_import = if let Some(stripped) = flags.strip_prefix("_directImport") {
      flags = stripped;
      true
    } else {
      false
    };
    let this_free = if let Some(stripped) = flags.strip_prefix("_thisFree") {
      flags = stripped;
      true
    } else {
      false
    };
    let deferred_import = if let Some(stripped) = flags.strip_prefix("_deferredImport") {
      flags = stripped;
      true
    } else {
      false
    };
    let asi_safe = if let Some(stripped) = flags.strip_prefix("_asiSafe") {
      let (flag, rest) = stripped.split_at(1);
      flags = rest;
      match flag {
        "0" => Some(false),
        "1" => Some(true),
        _ => return None,
      }
    } else {
      None
    };

    if !flags.is_empty() {
      return None;
    }

    Some(ModuleReferenceOptions {
      ids,
      call,
      direct_import,
      this_free,
      deferred_import,
      asi_safe,
      index,
    })
  }

  pub fn is_module_concatenated(&self, module: &ModuleIdentifier) -> bool {
    matches!(
      self.modules_map.get(module).expect("should have module"),
      ModuleInfo::Concatenated(_)
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::concatenated_module::ExternalModuleInfo;

  fn create_test_scope(index: usize) -> (ConcatenationScope, ModuleIdentifier) {
    let concat_module_id: ModuleIdentifier = "concat-module".into();
    let referenced_module_id: ModuleIdentifier = "referenced-module".into();

    let current_module = ConcatenatedModuleInfo {
      module: concat_module_id,
      ..Default::default()
    };

    let mut modules_map = IdentifierIndexMap::default();
    modules_map.insert(
      referenced_module_id,
      ModuleInfo::External(ExternalModuleInfo::new(index, referenced_module_id)),
    );

    (
      ConcatenationScope::new(concat_module_id, Arc::new(modules_map), current_module),
      referenced_module_id,
    )
  }

  #[test]
  fn create_module_reference_round_trips_through_matcher() {
    let (mut scope, referenced_module_id) = create_test_scope(7);
    let ids = [Atom::from("default"), Atom::from("named")];
    let flags = ModuleReferenceFlags {
      call: true,
      direct_import: true,
      this_free: true,
      deferred_import: true,
      asi_safe: Some(false),
    };

    let module_ref = scope.create_module_reference(&referenced_module_id, &ids, flags);
    assert!(scope.refs.is_empty());

    scope.enable_codegen_data_collection();
    scope.create_module_reference(&referenced_module_id, &ids, flags);
    let output = scope.take_codegen_data_output();
    let stored = output
      .refs()
      .get(&referenced_module_id)
      .and_then(|refs| refs.get(&module_ref))
      .expect("should store created module reference");
    let parsed = ConcatenationScope::match_module_reference(&module_ref)
      .expect("should parse full module reference");
    for reference in [stored, &parsed] {
      assert_eq!(reference.ids, ids);
      assert_eq!(reference.call, flags.call);
      assert_eq!(reference.direct_import, flags.direct_import);
      assert_eq!(reference.this_free, flags.this_free);
      assert_eq!(reference.deferred_import, flags.deferred_import);
      assert_eq!(reference.asi_safe, flags.asi_safe);
    }
    assert_eq!(stored.index, 0);
    assert_eq!(parsed.index, 7);
  }

  #[test]
  fn match_module_reference_accepts_identifier_without_property_access_suffix() {
    let parsed = ConcatenationScope::match_module_reference(
      "__rspack_module_ref3_ns_call_directImport_deferredImport_asiSafe1__",
    )
    .expect("should parse identifier-only module reference");

    assert!(parsed.ids.is_empty());
    assert!(parsed.call);
    assert!(parsed.direct_import);
    assert!(parsed.deferred_import);
    assert_eq!(parsed.asi_safe, Some(true));
    assert_eq!(parsed.index, 3);
  }

  #[test]
  fn match_module_reference_rejects_invalid_suffix() {
    assert!(
      ConcatenationScope::match_module_reference("__rspack_module_ref1_ns_asiSafe2__").is_none()
    );
  }
}
