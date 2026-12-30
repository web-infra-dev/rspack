use std::{
  collections::{BTreeMap, BTreeSet},
  fmt::Debug,
  hash::BuildHasherDefault,
};

use dyn_clone::{DynClone, clone_trait_object};
use hashlink::LinkedHashSet;
use indexmap::IndexMap;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsPreset, AsTuple2, AsVec},
};
use rspack_error::Result;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_intern::Atom;
use rspack_sources::{BoxSource, ConcatSource, RawStringSource, SourceExt};
use rspack_util::ext::IntoAny;
use rustc_hash::FxHasher;

use crate::{
  ExportsArgument, GenerateContext, ModuleCodeTemplate, RuntimeCondition, RuntimeGlobals,
  RuntimeNames,
};

pub struct InitFragmentContents {
  pub start: String,
  pub end: Option<String>,
}

#[cacheable]
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub enum InitFragmentKey {
  ESMImport(String),
  ESMDefaultInterop(String),
  ESMExports,
  ESMEmptyReexport(String),
  ESMUnusedReexport(String),
  ESMFakeNamespaceObjectFragment(String),
  ESMDeferImportNamespaceObjectFragment(String),
  ESMDynamicReexport(String),
  CommonJsExports(String),
  ModuleExternal(String),
  ExternalModule(String),
  AwaitDependencies,
  AsyncBoundary(String /* module_id */),
  ESMCompatibility,
  ModuleDecorator(String /* module_id */),
  Const(String),
}

impl RspackHash for InitFragmentKey {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      Self::ESMImport(value) => {
        "esm-import".hash(state);
        value.hash(state);
      }
      Self::ESMDefaultInterop(value) => {
        "esm-default-interop".hash(state);
        value.hash(state);
      }
      Self::ESMExports => "esm-exports".hash(state),
      Self::ESMEmptyReexport(value) => {
        "esm-empty-reexport".hash(state);
        value.hash(state);
      }
      Self::ESMUnusedReexport(value) => {
        "esm-unused-reexport".hash(state);
        value.hash(state);
      }
      Self::ESMFakeNamespaceObjectFragment(value) => {
        "esm-fake-namespace-object".hash(state);
        value.hash(state);
      }
      Self::ESMDeferImportNamespaceObjectFragment(value) => {
        "esm-defer-import-namespace-object".hash(state);
        value.hash(state);
      }
      Self::ESMDynamicReexport(value) => {
        "esm-dynamic-reexport".hash(state);
        value.hash(state);
      }
      Self::CommonJsExports(value) => {
        "commonjs-exports".hash(state);
        value.hash(state);
      }
      Self::ModuleExternal(value) => {
        "module-external".hash(state);
        value.hash(state);
      }
      Self::ExternalModule(value) => {
        "external-module".hash(state);
        value.hash(state);
      }
      Self::AwaitDependencies => "await-dependencies".hash(state),
      Self::AsyncBoundary(value) => {
        "async-boundary".hash(state);
        value.hash(state);
      }
      Self::ESMCompatibility => "esm-compatibility".hash(state),
      Self::ModuleDecorator(value) => {
        "module-decorator".hash(state);
        value.hash(state);
      }
      Self::Const(value) => {
        "const".hash(state);
        value.hash(state);
      }
    }
  }
}

impl InitFragmentKey {
  #[inline(always)]
  pub fn merge_fragments(&self, fragments: Vec<BoxInitFragment>) -> BoxInitFragment {
    if fragments.len() == 1 {
      first(fragments)
    } else {
      self.merge_multiple_fragments(fragments)
    }
  }

  fn merge_multiple_fragments(&self, fragments: Vec<BoxInitFragment>) -> BoxInitFragment {
    match self {
      InitFragmentKey::ESMImport(_) => {
        let mut iter = fragments.into_iter();
        let first = iter
          .next()
          .expect("keyed_fragments should at least have one value");
        let first = first
          .into_any()
          .downcast::<ConditionalInitFragment>()
          .expect("fragment of InitFragmentKey::ESMImport should be a ConditionalInitFragment");

        if matches!(first.runtime_condition, RuntimeCondition::Boolean(true)) {
          return first;
        }

        let mut res = first;
        for fragment in iter {
          let fragment = fragment
            .into_any()
            .downcast::<ConditionalInitFragment>()
            .expect("fragment of InitFragmentKey::ESMImport should be a ConditionalInitFragment");
          res.merge(*fragment);
          if matches!(res.runtime_condition, RuntimeCondition::Boolean(true)) {
            return res;
          }
        }
        res
      }
      InitFragmentKey::ESMExports => {
        let mut iter = fragments.into_iter();
        let first = iter
          .next()
          .expect("keyed_fragments should at least have one value");
        let mut first = first
          .into_any()
          .downcast::<ESMExportInitFragment>()
          .expect("fragment of InitFragmentKey::ESMExports should be a ESMExportInitFragment");
        for fragment in iter {
          let fragment = fragment
            .into_any()
            .downcast::<ESMExportInitFragment>()
            .expect("fragment of InitFragmentKey::ESMExports should be a ESMExportInitFragment");
          debug_assert_eq!(first.is_circular_module, fragment.is_circular_module);
          first.export_map.extend(fragment.export_map);
        }
        first
      }
      InitFragmentKey::ESMDefaultInterop(_) => fragments
        .into_iter()
        .map(|fragment| {
          fragment
            .into_any()
            .downcast::<DefaultInteropInitFragment>()
            .expect(
              "fragment of InitFragmentKey::ESMDefaultInterop should be a DefaultInteropInitFragment",
            )
        })
        .reduce(|mut first, other| {
          first.fragment.merge(other.fragment);
          first
        })
        .expect("keyed_fragments should at least have one value"),
      InitFragmentKey::AwaitDependencies => {
        let promises = fragments.into_iter().map(|f| f.into_any().downcast::<AwaitDependenciesInitFragment>().expect("fragment of InitFragmentKey::AwaitDependencies should be a AwaitDependenciesInitFragment")).flat_map(|f| f.promises).collect();
        AwaitDependenciesInitFragment::new(promises).boxed()
      }
      InitFragmentKey::ExternalModule(_) => {
        let mut iter = fragments.into_iter();
        let first = iter
          .next()
          .expect("keyed_fragments should at least have one value");

        let first = first
          .into_any()
          .downcast::<ExternalModuleInitFragment>()
          .expect(
            "fragment of InitFragmentKey::ExternalModule should be a ExternalModuleInitFragment",
          );

        let mut res = first;
        for fragment in iter {
          let fragment = fragment
            .into_any()
            .downcast::<ExternalModuleInitFragment>()
            .expect(
              "fragment of InitFragmentKey::ExternalModule should be a ExternalModuleInitFragment",
            );
          res = ExternalModuleInitFragment::merge(*res, *fragment);
        }
        res
      }
      InitFragmentKey::ESMFakeNamespaceObjectFragment(_)
      | InitFragmentKey::ESMDeferImportNamespaceObjectFragment(_)
      | InitFragmentKey::AsyncBoundary(_)
      | InitFragmentKey::ESMEmptyReexport(_)
      | InitFragmentKey::ESMUnusedReexport(_)
      | InitFragmentKey::ESMDynamicReexport(_)
      | InitFragmentKey::ModuleExternal(_)
      | InitFragmentKey::ModuleDecorator(_)
      | InitFragmentKey::CommonJsExports(_)
      | InitFragmentKey::ESMCompatibility
      | InitFragmentKey::Const(_) => first(fragments),
    }
  }
}

#[inline]
fn first(fragments: Vec<BoxInitFragment>) -> BoxInitFragment {
  fragments
    .into_iter()
    .next()
    .expect("should at least have one fragment")
}

pub trait InitFragmentRenderContext {
  fn runtime_condition_expression(&mut self, runtime_condition: &RuntimeCondition) -> String;
  fn runtime_template(&mut self) -> &mut ModuleCodeTemplate;
}

#[cacheable_dyn]
pub trait InitFragment: IntoAny + DynClone + Debug + Sync + Send {
  /// Only chunk fragments are hashed as code generation metadata.
  fn update_hash(&self, names: &RuntimeNames, state: &mut RspackHasher);

  fn is_unconditional_esm_import(&self) -> bool {
    false
  }

  /// getContent + getEndContent
  fn contents(
    self: Box<Self>,
    context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents>;

  fn stage(&self) -> InitFragmentStage;

  fn position(&self) -> i32;

  fn key(&self) -> &InitFragmentKey;

  fn top_level_decl_symbols(&self) -> &[Atom] {
    &[]
  }
}

clone_trait_object!(InitFragment);

pub trait InitFragmentExt {
  fn boxed(self) -> BoxInitFragment;
}

impl<T: InitFragment + 'static> InitFragmentExt for T {
  fn boxed(self) -> BoxInitFragment {
    Box::new(self)
  }
}

#[cacheable]
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum InitFragmentStage {
  StageConstants,
  StageAsyncBoundary,
  StageESMExports,
  StageESMImports,
  StageProvides,
  StageAsyncDependencies,
  StageAsyncESMImports,
}

impl RspackHash for InitFragmentStage {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      Self::StageConstants => "constants",
      Self::StageAsyncBoundary => "async-boundary",
      Self::StageESMExports => "esm-exports",
      Self::StageESMImports => "esm-imports",
      Self::StageProvides => "provides",
      Self::StageAsyncDependencies => "async-dependencies",
      Self::StageAsyncESMImports => "async-esm-imports",
    }
    .hash(state);
  }
}

/// InitFragment.addToSource
pub fn render_init_fragments(
  source: BoxSource,
  mut fragments: Vec<BoxInitFragment>,
  context: &mut dyn InitFragmentRenderContext,
) -> Result<BoxSource> {
  // here use sort_by_key because need keep order equal stage fragments
  fragments.sort_by(|a, b| {
    let stage = a.stage().cmp(&b.stage());
    if !stage.is_eq() {
      return stage;
    }
    a.position().cmp(&b.position())
  });

  let mut keyed_fragments: IndexMap<
    InitFragmentKey,
    Vec<BoxInitFragment>,
    BuildHasherDefault<FxHasher>,
  > = IndexMap::default();
  for fragment in fragments {
    let key = fragment.key();
    if let Some(value) = keyed_fragments.get_mut(key) {
      // An unconditional first import already determines the merged fragment.
      if matches!(key, InitFragmentKey::ESMImport(_)) && value[0].is_unconditional_esm_import() {
        continue;
      }
      value.push(fragment);
    } else {
      keyed_fragments.insert(key.clone(), vec![fragment]);
    }
  }

  let mut end_contents = vec![];
  let mut concat_source = ConcatSource::default();

  for (key, fragments) in keyed_fragments {
    let f = key.merge_fragments(fragments);
    let contents = f.contents(context)?;
    concat_source.add(RawStringSource::from(contents.start));
    if let Some(end_content) = contents.end {
      end_contents.push(RawStringSource::from(end_content))
    }
  }

  concat_source.add(source);

  for content in end_contents.into_iter().rev() {
    concat_source.add(content);
  }

  Ok(concat_source.boxed())
}

pub type BoxInitFragment = Box<dyn InitFragment>;
pub type BoxModuleInitFragment = BoxInitFragment;
pub type BoxChunkInitFragment = BoxInitFragment;
pub type ModuleInitFragments = Vec<BoxModuleInitFragment>;
pub type ChunkInitFragments = Vec<BoxChunkInitFragment>;

impl InitFragmentRenderContext for GenerateContext<'_> {
  fn runtime_condition_expression(&mut self, runtime_condition: &RuntimeCondition) -> String {
    self.runtime_template.runtime_condition_expression(
      self.compilation,
      Some(runtime_condition),
      self.runtime,
    )
  }

  fn runtime_template(&mut self) -> &mut ModuleCodeTemplate {
    self.runtime_template
  }
}

pub struct ChunkRenderContext;

impl InitFragmentRenderContext for ChunkRenderContext {
  fn runtime_condition_expression(&mut self, _runtime_condition: &RuntimeCondition) -> String {
    unreachable!("should not call runtime condition expression in chunk render context")
  }

  fn runtime_template(&mut self) -> &mut ModuleCodeTemplate {
    unreachable!("should not call runtime template in chunk render context")
  }
}

#[cacheable]
#[derive(Debug, Clone, rspack_hash::RspackHash)]
pub struct NormalInitFragment {
  content: String,
  stage: InitFragmentStage,
  position: i32,
  key: InitFragmentKey,
  end_content: Option<String>,
  #[cacheable(with=AsVec<AsPreset>)]
  top_level_decl_symbols: Vec<Atom>,
}

impl NormalInitFragment {
  pub fn new(
    content: String,
    stage: InitFragmentStage,
    position: i32,
    key: InitFragmentKey,
    end_content: Option<String>,
  ) -> Self {
    NormalInitFragment {
      content,
      stage,
      position,
      key,
      end_content,
      top_level_decl_symbols: Vec::new(),
    }
  }

  pub fn with_top_level_decl_symbols(mut self, top_level_decl_symbols: Vec<Atom>) -> Self {
    self.top_level_decl_symbols = top_level_decl_symbols;
    self
  }
}

#[cacheable_dyn]
impl InitFragment for NormalInitFragment {
  fn update_hash(&self, _names: &RuntimeNames, state: &mut RspackHasher) {
    self.hash(state);
  }

  fn contents(
    self: Box<Self>,
    _context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents> {
    Ok(InitFragmentContents {
      start: self.content,
      end: self.end_content,
    })
  }

  fn stage(&self) -> InitFragmentStage {
    self.stage
  }

  fn position(&self) -> i32 {
    self.position
  }

  fn key(&self) -> &InitFragmentKey {
    &self.key
  }

  fn top_level_decl_symbols(&self) -> &[Atom] {
    &self.top_level_decl_symbols
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub enum ESMExportBinding {
  Getter(#[cacheable(with=AsPreset)] Atom),
  Value(#[cacheable(with=AsPreset)] Atom),
}

impl RspackHash for ESMExportBinding {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      ESMExportBinding::Getter(value) => {
        "getter".hash(state);
        value.hash(state);
      }
      ESMExportBinding::Value(value) => {
        "value".hash(state);
        value.hash(state);
      }
    }
  }
}

#[cacheable]
#[derive(Debug, Clone, rspack_hash::RspackHash)]
pub struct ESMExportInitFragment {
  exports_argument: ExportsArgument,
  // TODO: should be a map
  #[cacheable(with=AsVec<AsTuple2<AsPreset>>)]
  export_map: Vec<(Atom, ESMExportBinding)>,
  is_circular_module: Option<bool>,
}

impl ESMExportInitFragment {
  pub fn new(
    exports_argument: ExportsArgument,
    export_map: Vec<(Atom, ESMExportBinding)>,
    is_circular_module: Option<bool>,
  ) -> Self {
    Self {
      exports_argument,
      export_map,
      is_circular_module,
    }
  }
}

#[cacheable_dyn]
impl InitFragment for ESMExportInitFragment {
  fn update_hash(&self, _names: &RuntimeNames, state: &mut RspackHasher) {
    self.hash(state);
  }

  fn contents(
    mut self: Box<Self>,
    context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents> {
    let runtime_template = context.runtime_template();

    self
      .export_map
      .sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));

    // The runtime registers getters before values. Render every export through
    // the last getter as a getter, leaving only the sorted suffix as values.
    let getter_count = self
      .export_map
      .iter()
      .rposition(|(_, binding)| matches!(binding, ESMExportBinding::Getter(_)))
      .map_or(0, |i| i + 1);

    let exports = runtime_template.render_exports_argument(self.exports_argument);
    let getter_len: usize = runtime_template
      .returning_function_parts("", "")
      .iter()
      .map(|part| part.len())
      .sum();
    let define =
      runtime_template.render_runtime_globals_str(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS);
    // Reserve for the unquoted names, values and separators. Escaping a
    // property name may still grow the buffer.
    let entries_len: usize = self
      .export_map
      .iter()
      .map(|(key, binding)| {
        let (ESMExportBinding::Getter(value) | ESMExportBinding::Value(value)) = binding;
        key.len() + value.len() + ",\n  : ".len()
      })
      .sum();
    let render_at_end = self.is_circular_module == Some(false);
    // Include the call and both object literals when the values are split out.
    let mut content = String::with_capacity(
      define.len()
        + exports.len()
        + "(, {\n}, {\n});\n".len()
        + entries_len
        + getter_count * getter_len
        + usize::from(render_at_end),
    );
    if render_at_end {
      content.push('\n');
    }
    content.push_str(define);
    content.push('(');
    content.push_str(exports);
    content.push_str(", {");
    for (i, (key, binding)) in self.export_map.iter().enumerate() {
      if i == getter_count {
        content.push_str("\n}, {");
      } else if i > 0 {
        content.push(',');
      }
      content.push_str("\n  ");
      let (ESMExportBinding::Getter(value) | ESMExportBinding::Value(value)) = binding;
      if i < getter_count {
        runtime_template.push_export_property(
          &mut content,
          key,
          runtime_template.returning_function_parts(value, ""),
        )?;
      } else {
        runtime_template.push_export_property(&mut content, key, [value.as_str()])?;
      }
    }
    content.push_str("\n});\n");

    let res = if !render_at_end {
      InitFragmentContents {
        start: content,
        end: None,
      }
    } else {
      InitFragmentContents {
        start: String::new(),
        end: Some(content),
      }
    };
    Ok(res)
  }

  fn stage(&self) -> InitFragmentStage {
    InitFragmentStage::StageESMExports
  }

  fn position(&self) -> i32 {
    1
  }

  fn key(&self) -> &InitFragmentKey {
    &InitFragmentKey::ESMExports
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct AwaitDependenciesInitFragment {
  #[cacheable(with=AsVec)]
  promises: LinkedHashSet<String, BuildHasherDefault<FxHasher>>,
}

impl AwaitDependenciesInitFragment {
  pub fn new(promises: LinkedHashSet<String, BuildHasherDefault<FxHasher>>) -> Self {
    Self { promises }
  }

  pub fn new_single(promise: String) -> Self {
    let mut promises = LinkedHashSet::default();
    promises.insert(promise);
    Self { promises }
  }
}

#[cacheable_dyn]
impl InitFragment for AwaitDependenciesInitFragment {
  fn update_hash(&self, _names: &RuntimeNames, state: &mut RspackHasher) {
    for promise in &self.promises {
      promise.hash(state);
    }
  }

  fn contents(
    self: Box<Self>,
    _context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents> {
    if self.promises.is_empty() {
      Ok(InitFragmentContents {
        start: String::new(),
        end: None,
      })
    } else if self.promises.len() == 1 {
      let sep = self.promises.front().expect("at least have one");
      Ok(InitFragmentContents {
        start: format!(
          "var __rspack_async_deps = __rspack_load_async_deps([{sep}]);\n{sep} = (__rspack_async_deps.then ? (await __rspack_async_deps)() : __rspack_async_deps)[0];"
        ),
        end: None,
      })
    } else {
      let sep = Vec::from_iter(self.promises).join(", ");
      Ok(InitFragmentContents {
        start: format!(
          "var __rspack_async_deps = __rspack_load_async_deps([{sep}]);\n([{sep}] = __rspack_async_deps.then ? (await __rspack_async_deps)() : __rspack_async_deps);"
        ),
        end: None,
      })
    }
  }

  fn stage(&self) -> InitFragmentStage {
    InitFragmentStage::StageAsyncDependencies
  }

  fn position(&self) -> i32 {
    0
  }

  fn key(&self) -> &InitFragmentKey {
    &InitFragmentKey::AwaitDependencies
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct ConditionalInitFragment {
  content: String,
  stage: InitFragmentStage,
  position: i32,
  key: InitFragmentKey,
  end_content: Option<String>,
  runtime_condition: RuntimeCondition,
}

impl ConditionalInitFragment {
  pub fn new(
    content: String,
    stage: InitFragmentStage,
    position: i32,
    key: InitFragmentKey,
    end_content: Option<String>,
    runtime_condition: RuntimeCondition,
  ) -> Self {
    ConditionalInitFragment {
      content,
      stage,
      position,
      key,
      end_content,
      runtime_condition,
    }
  }

  pub fn content(&self) -> &str {
    &self.content
  }

  pub fn merge(&mut self, other: Self) {
    match (&mut self.runtime_condition, &other.runtime_condition) {
      (RuntimeCondition::Boolean(true), _) => {}
      (_, RuntimeCondition::Boolean(true)) | (RuntimeCondition::Boolean(false), _) => *self = other,
      (_, RuntimeCondition::Boolean(false)) => {}
      (RuntimeCondition::Spec(a), RuntimeCondition::Spec(b)) => a.extend(b),
    }
  }
}

#[cacheable_dyn]
impl InitFragment for ConditionalInitFragment {
  fn update_hash(&self, names: &RuntimeNames, state: &mut RspackHasher) {
    // Preserve the derived field encoding while resolving runtime IDs by name.
    state.write(b"{content:");
    self.content.hash(state);
    state.write(b",stage:");
    self.stage.hash(state);
    state.write(b",position:");
    self.position.hash(state);
    state.write(b",key:");
    self.key.hash(state);
    if let Some(end_content) = &self.end_content {
      state.write(b",end_content:");
      end_content.hash(state);
    }
    state.write(b",runtime_condition:");
    self.runtime_condition.update_hash(names, state);
    state.write(b"}");
  }

  fn is_unconditional_esm_import(&self) -> bool {
    matches!(self.runtime_condition, RuntimeCondition::Boolean(true))
  }

  fn contents(
    self: Box<Self>,
    context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents> {
    Ok(
      if matches!(self.runtime_condition, RuntimeCondition::Boolean(false))
        || self.content.is_empty()
      {
        InitFragmentContents {
          start: String::new(),
          end: Some(String::new()),
        }
      } else if matches!(self.runtime_condition, RuntimeCondition::Boolean(true)) {
        InitFragmentContents {
          start: self.content,
          end: self.end_content,
        }
      } else {
        let condition = context.runtime_condition_expression(&self.runtime_condition);
        if condition == "true" {
          InitFragmentContents {
            start: self.content,
            end: self.end_content,
          }
        } else {
          InitFragmentContents {
            start: wrap_in_condition(&condition, &self.content),
            end: self.end_content.map(|c| wrap_in_condition(&condition, &c)),
          }
        }
      },
    )
  }

  fn stage(&self) -> InitFragmentStage {
    self.stage
  }

  fn position(&self) -> i32 {
    self.position
  }

  fn key(&self) -> &InitFragmentKey {
    &self.key
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct DefaultInteropInitFragment {
  import_var: String,
  fragment: ConditionalInitFragment,
}

impl DefaultInteropInitFragment {
  pub fn new(
    import_var: String,
    stage: InitFragmentStage,
    position: i32,
    runtime_condition: RuntimeCondition,
  ) -> Self {
    let key = InitFragmentKey::ESMDefaultInterop(import_var.clone());
    Self {
      import_var,
      fragment: ConditionalInitFragment::new(
        String::new(),
        stage,
        position,
        key,
        None,
        runtime_condition,
      ),
    }
  }

  pub fn import_var(&self) -> &str {
    &self.import_var
  }
}

#[cacheable_dyn]
impl InitFragment for DefaultInteropInitFragment {
  fn update_hash(&self, names: &RuntimeNames, state: &mut RspackHasher) {
    state.write(b"{import_var:");
    self.import_var.hash(state);
    state.write(b",fragment:");
    self.fragment.update_hash(names, state);
    state.write(b"}");
  }

  fn contents(
    self: Box<Self>,
    context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents> {
    let Self {
      import_var,
      mut fragment,
    } = *self;
    let runtime_template = context.runtime_template();
    if matches!(fragment.runtime_condition, RuntimeCondition::Boolean(false))
      || !runtime_template.uses_default_interop(&import_var)
    {
      return Ok(InitFragmentContents {
        start: String::new(),
        end: None,
      });
    }
    fragment.content = runtime_template.default_interop_statement(&import_var, false);
    Box::new(fragment).contents(context)
  }

  fn stage(&self) -> InitFragmentStage {
    self.fragment.stage
  }

  fn position(&self) -> i32 {
    self.fragment.position
  }

  fn key(&self) -> &InitFragmentKey {
    &self.fragment.key
  }
}

fn wrap_in_condition(condition: &str, source: &str) -> String {
  rspack_util::concat_string!("if (", condition, ") {\n  ", source, "\n}")
}

#[cacheable]
#[derive(Debug, Clone, rspack_hash::RspackHash)]
pub struct ExternalModuleInitFragment {
  imported_module: String,
  // webpack also supports `ImportSpecifiers` but not ever used.
  import_specifiers: BTreeMap<String, BTreeSet<String>>,
  default_import: Option<String>,
  #[cacheable(with=AsVec<AsPreset>)]
  top_level_decl_symbols: Vec<Atom>,
  stage: InitFragmentStage,
  position: i32,
  key: InitFragmentKey,
}

impl ExternalModuleInitFragment {
  pub fn new(
    imported_module: String,
    import_specifiers: Vec<(String, String)>,
    default_import: Option<String>,
    stage: InitFragmentStage,
    position: i32,
  ) -> Self {
    let mut self_import_specifiers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (name, value) in import_specifiers {
      if let Some(set) = self_import_specifiers.get_mut(&name) {
        set.insert(value);
      } else {
        let mut set = BTreeSet::new();
        set.insert(value);
        self_import_specifiers.insert(name, set);
      }
    }

    let key = InitFragmentKey::ExternalModule(format!(
      "external module imports|{}|{}",
      imported_module,
      default_import.as_deref().unwrap_or("null"),
    ));
    let top_level_decl_symbols =
      Self::collect_top_level_decl_symbols(&self_import_specifiers, default_import.as_deref());

    Self {
      imported_module,
      import_specifiers: self_import_specifiers,
      default_import,
      top_level_decl_symbols,
      stage,
      position,
      key,
    }
  }

  fn collect_top_level_decl_symbols(
    import_specifiers: &BTreeMap<String, BTreeSet<String>>,
    default_import: Option<&str>,
  ) -> Vec<Atom> {
    let mut symbols = import_specifiers
      .values()
      .flatten()
      .cloned()
      .collect::<BTreeSet<_>>();
    if let Some(default_import) = default_import {
      symbols.insert(default_import.to_string());
    }
    symbols.into_iter().map(Atom::from).collect()
  }

  pub fn merge(
    one: ExternalModuleInitFragment,
    other: ExternalModuleInitFragment,
  ) -> Box<ExternalModuleInitFragment> {
    let Self {
      imported_module,
      mut import_specifiers,
      default_import,
      stage,
      position,
      key,
      ..
    } = one;
    for (name, value) in other.import_specifiers {
      if let Some(set) = import_specifiers.get_mut(&name) {
        set.extend(value);
      } else {
        import_specifiers.insert(name, value);
      }
    }
    let top_level_decl_symbols =
      Self::collect_top_level_decl_symbols(&import_specifiers, default_import.as_deref());

    Box::new(Self {
      imported_module,
      import_specifiers,
      default_import,
      top_level_decl_symbols,
      stage,
      position,
      key,
    })
  }
}

#[cacheable_dyn]
impl InitFragment for ExternalModuleInitFragment {
  fn update_hash(&self, _names: &RuntimeNames, state: &mut RspackHasher) {
    self.hash(state);
  }

  fn contents(
    self: Box<Self>,
    _context: &mut dyn InitFragmentRenderContext,
  ) -> Result<InitFragmentContents> {
    let mut named_imports = vec![];

    for (name, specifiers) in self.import_specifiers {
      for spec in specifiers {
        if name == spec {
          named_imports.push(spec);
        } else {
          named_imports.push(format!("{name} as {spec}"));
        }
      }
    }

    let mut imports_string: String;
    imports_string = if named_imports.is_empty() {
      String::new()
    } else {
      format!("{{{}}}", named_imports.join(", "))
    };

    if let Some(default_import) = self.default_import {
      imports_string = format!(
        "{}{}",
        default_import,
        if imports_string.is_empty() {
          String::new()
        } else {
          format!(", {imports_string}")
        }
      );
    }

    let start = format!(
      "import {} from {};\n",
      imports_string,
      rspack_util::json_stringify_str(&self.imported_module)
    );

    Ok(InitFragmentContents { start, end: None })
  }

  fn stage(&self) -> InitFragmentStage {
    self.stage
  }

  fn position(&self) -> i32 {
    self.position
  }

  fn key(&self) -> &InitFragmentKey {
    &self.key
  }

  fn top_level_decl_symbols(&self) -> &[Atom] {
    &self.top_level_decl_symbols
  }
}
