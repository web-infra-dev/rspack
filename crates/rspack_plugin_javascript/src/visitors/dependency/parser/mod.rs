use rspack_intern::AtomRef;
use rspack_util::{
  SpanExt,
  sort::SortExt,
  swc::{AstSubRangeExt, RspackComments},
};
mod call_hooks_name;
pub mod estree;
mod location_advancer;
mod walk;
mod walk_block_pre;
mod walk_module_pre;
mod walk_pre;
mod walk_this;

use std::{
  fmt::Display,
  hash::{Hash, Hasher},
  sync::Arc,
};

use bitflags::bitflags;
pub use call_hooks_name::CallHooksName;
use compact_str::CompactString;
use rspack_cacheable::{
  cacheable,
  with::{AsCacheable, AsOption, AsPreset, AsVec},
};
use rspack_core::{
  AsyncDependenciesBlock, AsyncDependenciesBlockId, BoxDependency, BuildInfo, BuildMeta,
  CompilerOptions, ConstDependency, DependenciesBlock, DependenciesBlockData, Dependency,
  DependencyCodeGeneration, DependencyCodeGenerationRef, DependencyId, DependencyLocation,
  DependencyRange, FactoryMeta, ImportMetaKnownProperties, JavascriptParserCommonjsExportsOption,
  JavascriptParserOptions, ModuleIdentifier, ModuleLayer, ModuleType, ParseMeta, ResourceData,
  ResourceIdentifier, SideEffectsBailoutItemWithSpan, ValueCacheVersions,
};
use rspack_error::{Diagnostic, Result};
use rspack_util::fx_hash::FxIndexSet;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{
  ArrayPattern, AssignmentPattern, Ast, AstNode, BindingIdentifier, BindingPattern,
  BindingPatternData, BindingRestElement, CallExpression, Decl, DeclData, Expr, ExprData,
  FormalParameters, GetSpan, IdentifierReference, MemberExpression, MetaProperty, NodeId,
  ObjectPattern, Program, PropertyKey, PropertyKeyData, SourceType, Span, SubRange, SymbolId,
  ThisExpression,
};
use swc_next_ecma_semantic::{Semantic, scope::ScopeFlags};
use walk_this::ThisFreeState;
pub(crate) use walk_this::{is_this_free_function, is_this_free_function_expression};

use crate::{
  Atom, BoxJavascriptParserPlugin,
  dependency::{DependencyBranchGuard, local_module::LocalModule},
  parser_and_generator::ParserRuntimeRequirementsData,
  parser_plugin::{
    self, CreatedRequireReferencesState, ImportsReferencesState, InnerGraphParserPlugin,
    JavaScriptParserPluginDrive, JavascriptParserPlugin, NESTED_IDENTIFIER_TAG, NestedRequireData,
    RequireReferencesState, inner_graph::state::InnerGraphState,
  },
  utils::eval::{self, BasicEvaluatedExpression},
  visitors::{
    PatternIdentifier, ScanDependenciesResult,
    dependency::parser::location_advancer::DependencyLocationAdvancer,
    scope_info::{
      BindingState, IdentifierResolution, ScopeInfoDB, ScopeInfoId, SymbolBinding, TagInfo,
      TagInfoId, VariableInfo, VariableInfoFlags,
    },
  },
};

pub trait TagInfoData: Clone + Sized + 'static {
  fn into_any(data: Self) -> Box<dyn anymap::CloneAny>;

  fn downcast(any: Box<dyn anymap::CloneAny>) -> Self;

  fn downcast_ref(any: &dyn anymap::CloneAny) -> &Self;

  fn downcast_mut(any: &mut dyn anymap::CloneAny) -> &mut Self;
}

fn atom_from_wtf8(value: &swc_next_allocator::wtf8::Wtf8) -> Atom {
  Atom::from(value.to_string_lossy().as_ref())
}

pub(crate) fn member_property_to_atom(ast: &Ast<'_>, expr: Expr) -> Option<Atom> {
  Some(match ast.expr_data(expr) {
    ExprData::StringLiteral(node) => atom_from_wtf8(ast.get_wtf8(node.value(ast))),
    ExprData::BooleanLiteral(node) => Atom::from(if node.value(ast) { "true" } else { "false" }),
    ExprData::NullLiteral(_) => Atom::from("null"),
    ExprData::NumericLiteral(node) => {
      Atom::from(rspack_util::ryu_js::Buffer::new().format(node.value(ast)))
    }
    ExprData::BigIntLiteral(node) => Atom::from(node.value(ast)?.to_string()),
    ExprData::RegExpLiteral(node) => {
      let pattern = ast.get_utf8(node.pattern(ast));
      let mut flags = ast.get_utf8(node.flags(ast)).chars().collect::<Vec<_>>();
      flags.sort_insertion();
      let mut property = String::with_capacity(pattern.len() + flags.len() + 2);
      property.push('/');
      property.push_str(pattern);
      property.push('/');
      property.extend(flags);
      Atom::from(property)
    }
    ExprData::TemplateLiteral(node)
      if node.expressions(ast).is_empty() && node.quasis(ast).len() == 1 =>
    {
      let quasi = ast.first(node.quasis(ast))?;
      if quasi.is_cooked_undefined(ast) {
        Atom::from(ast.get_utf8(quasi.raw(ast)))
      } else {
        atom_from_wtf8(ast.get_wtf8(quasi.cooked(ast)))
      }
    }
    _ => return None,
  })
}

/// Resolve the key of a computed member expression.
///
/// SWC Next 0.2.2+ exposes every expression key (including literals such as
/// `obj["key"]`) through `PropertyKeyData::Expr`.
pub(crate) fn member_property_key_to_atom(ast: &Ast<'_>, key: PropertyKey) -> Option<Atom> {
  member_property_key_data_to_atom(ast, ast.property_key_data(key))
}

fn member_property_key_data_to_atom(ast: &Ast<'_>, key: PropertyKeyData) -> Option<Atom> {
  match key {
    PropertyKeyData::Expr(expr) => member_property_to_atom(ast, expr),
    PropertyKeyData::IdentifierName(_) => None,
  }
}

fn member_property_key_data_can_be_atom(ast: &Ast<'_>, key: PropertyKeyData) -> bool {
  match key {
    PropertyKeyData::Expr(expr) => match ast.expr_data(expr) {
      ExprData::StringLiteral(_)
      | ExprData::BooleanLiteral(_)
      | ExprData::NullLiteral(_)
      | ExprData::NumericLiteral(_)
      | ExprData::BigIntLiteral(_)
      | ExprData::RegExpLiteral(_) => true,
      ExprData::TemplateLiteral(template) => {
        template.expressions(ast).is_empty() && template.quasis(ast).len() == 1
      }
      _ => false,
    },
    PropertyKeyData::IdentifierName(_) => false,
  }
}

impl<T> TagInfoData for T
where
  T: Clone + Sized + 'static,
{
  fn into_any(data: Self) -> Box<dyn anymap::CloneAny> {
    Box::new(data)
  }

  fn downcast(any: Box<dyn anymap::CloneAny>) -> Self {
    *(any as Box<dyn std::any::Any>)
      .downcast()
      .expect("TagInfoData should be downcasted from correct tag info")
  }

  fn downcast_ref(any: &dyn anymap::CloneAny) -> &Self {
    let any = any as &dyn std::any::Any;
    any
      .downcast_ref()
      .expect("TagInfoData should be downcasted from correct tag info")
  }

  fn downcast_mut(any: &mut dyn anymap::CloneAny) -> &mut Self {
    let any = any as &mut dyn std::any::Any;
    any
      .downcast_mut()
      .expect("TagInfoData should be downcasted from correct tag info")
  }
}

// Most parsed member chains are one or two segments long, so keep them inline.
pub type AtomMembers = SmallVec<[Atom; 2]>;
pub type OptionalMembers = SmallVec<[bool; 4]>;
pub type MemberRanges = SmallVec<[Span; 2]>;
type RawMembers = SmallVec<[RawMember; 4]>;

/// Keep the AST handle and the effective optional flag until a hook needs
/// the property name and object span. Four segments fit in 32 bytes.
struct RawMember {
  node: MemberExpression,
  optional: bool,
}

impl RawMember {
  fn atom(&self, ast: &Ast<'_>) -> Atom {
    match ast.property_key_data(self.node.property(ast)) {
      PropertyKeyData::IdentifierName(identifier) => Atom::from(ast.get_utf8(identifier.name(ast))),
      property => member_property_key_data_to_atom(ast, property)
        .expect("validated computed member property should convert to an atom"),
    }
  }
}

struct RawExtractedMemberExpressionChainData {
  object: Expr,
  members: RawMembers,
}

/// Preserve extraction order (outermost first) for consumers that reverse it.
fn materialize_members(
  ast: &Ast<'_>,
  members: &[RawMember],
) -> (AtomMembers, OptionalMembers, MemberRanges) {
  let mut atoms = AtomMembers::with_capacity(members.len());
  let mut optionals = OptionalMembers::with_capacity(members.len());
  let mut ranges = MemberRanges::with_capacity(members.len());
  for member in members {
    atoms.push(member.atom(ast));
    optionals.push(member.optional);
    ranges.push(member.node.object(ast).span(ast));
  }
  (atoms, optionals, ranges)
}

#[derive(Debug)]
pub struct ExtractedMemberExpressionChainData {
  pub object: Expr,
  pub members: AtomMembers,
  pub members_optionals: OptionalMembers,
  pub member_ranges: MemberRanges,
}

bitflags! {
  #[derive(Clone, Copy)]
  pub struct AllowedMemberTypes: u8 {
    const CallExpression = 1 << 0;
    const Expression = 1 << 1;
  }
}

#[derive(Debug)]
pub enum MemberExpressionInfo {
  Call(CallExpressionInfo),
  Expression(ExpressionExpressionInfo),
}

#[derive(Debug)]
pub struct CallExpressionInfo {
  pub call: CallExpression,
  pub root_info: ExportedVariableInfo,
  pub callee_members: AtomMembers,
  pub members: AtomMembers,
  pub members_optionals: OptionalMembers,
  pub member_ranges: MemberRanges,
}

#[derive(Debug)]
pub struct ExpressionExpressionInfo {
  pub name: CompactString,
  pub root_info: ExportedVariableInfo,
  pub members: AtomMembers,
  pub members_optionals: OptionalMembers,
  pub member_ranges: MemberRanges,
}

#[derive(Debug, Clone)]
pub enum ExportedVariableInfo {
  Name(Atom),
  VariableInfo(BindingState),
}

fn object_and_members_to_name(object: &str, members_reversed: &[impl AsRef<str>]) -> CompactString {
  let total_len = object.len()
    + members_reversed.len()
    + members_reversed
      .iter()
      .map(|m| m.as_ref().len())
      .sum::<usize>();

  let mut name = CompactString::with_capacity(total_len);
  name.push_str(object);
  let iter = members_reversed.iter();
  for member in iter.rev() {
    name.push('.');
    name.push_str(member.as_ref());
  }
  name
}

pub trait RootName {
  fn get_root_name<'ast>(&self, _ast: &Ast<'ast>) -> Option<&'ast str> {
    None
  }
}

impl RootName for Expr {
  fn get_root_name<'ast>(&self, ast: &Ast<'ast>) -> Option<&'ast str> {
    match ast.expr_data(*self) {
      ExprData::IdentifierReference(ident) => ident.get_root_name(ast),
      ExprData::ThisExpression(this) => this.get_root_name(ast),
      ExprData::MetaProperty(meta) => meta.get_root_name(ast),
      _ => None,
    }
  }
}

impl RootName for ThisExpression {
  fn get_root_name<'ast>(&self, _ast: &Ast<'ast>) -> Option<&'ast str> {
    Some("this")
  }
}

impl RootName for IdentifierReference {
  fn get_root_name<'ast>(&self, ast: &Ast<'ast>) -> Option<&'ast str> {
    Some(ast.get_utf8(self.name(ast)))
  }
}

impl RootName for MetaProperty {
  fn get_root_name<'ast>(&self, ast: &Ast<'ast>) -> Option<&'ast str> {
    match (
      ast.get_utf8(self.meta(ast).name(ast)),
      ast.get_utf8(self.property(ast).name(ast)),
    ) {
      ("new", "target") => Some("new.target"),
      ("import", "meta") => Some("import.meta"),
      _ => None,
    }
  }
}

pub struct NameInfo<'a> {
  pub name: &'a str,
  pub info: Option<VariableInfo<'a>>,
}

pub enum PatRef {
  Borrowed(BindingPattern),
  Owned(BindingPattern),
}

impl PatRef {
  pub(crate) fn as_pat(&self) -> BindingPattern {
    match self {
      PatRef::Borrowed(pattern) | PatRef::Owned(pattern) => *pattern,
    }
  }
}

#[derive(Clone, Copy, Debug)]
pub enum TopLevelScope {
  Top,
  ArrowFunction,
  False,
}

#[derive(Debug, Clone, Copy)]
pub struct StatementPath {
  span: Span,
  /// Where the statement starts, including a `(` around its expression.
  start: u32,
}

impl StatementPath {
  fn span(&self) -> Span {
    self.span
  }
}

impl StatementPath {
  fn from_span(span: Span) -> Self {
    Self {
      span,
      start: span.start,
    }
  }
}

impl From<Span> for StatementPath {
  fn from(value: Span) -> Self {
    Self::from_span(value)
  }
}

#[cacheable]
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct DestructuringAssignmentProperty {
  pub range: DependencyRange,
  #[cacheable(with=AsPreset)]
  pub id: Atom,
  #[cacheable(omit_bounds, with=AsOption<AsCacheable>)]
  pub pattern: Option<DestructuringAssignmentProperties>,
  pub shorthand: bool,
}

#[cacheable]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DestructuringAssignmentProperties {
  #[cacheable(with=AsVec<AsCacheable>)]
  inner: FxIndexSet<DestructuringAssignmentProperty>,
}

impl Hash for DestructuringAssignmentProperties {
  fn hash<H: Hasher>(&self, state: &mut H) {
    for prop in &self.inner {
      prop.hash(state);
    }
  }
}

impl DestructuringAssignmentProperties {
  pub fn insert(&mut self, prop: DestructuringAssignmentProperty) -> bool {
    self.inner.insert(prop)
  }

  pub fn extend(&mut self, other: Self) {
    self.inner.extend(other.inner);
  }

  pub fn iter(&self) -> impl Iterator<Item = &DestructuringAssignmentProperty> {
    self.inner.iter()
  }

  pub fn traverse_on_leaf<'a, F>(&'a self, on_leaf_node: &mut F)
  where
    F: FnMut(&mut Vec<&'a DestructuringAssignmentProperty>),
  {
    self.traverse_impl(on_leaf_node, &mut |_| {}, &mut Vec::new());
  }

  pub fn traverse_on_enter<'a, F>(&'a self, on_enter_node: &mut F)
  where
    F: FnMut(&mut Vec<&'a DestructuringAssignmentProperty>),
  {
    self.traverse_impl(&mut |_| {}, on_enter_node, &mut Vec::new());
  }

  fn traverse_impl<'a, L, E>(
    &'a self,
    on_leaf_node: &mut L,
    on_enter_node: &mut E,
    stack: &mut Vec<&'a DestructuringAssignmentProperty>,
  ) where
    L: FnMut(&mut Vec<&'a DestructuringAssignmentProperty>),
    E: FnMut(&mut Vec<&'a DestructuringAssignmentProperty>),
  {
    for prop in &self.inner {
      stack.push(prop);
      on_enter_node(stack);
      // Empty nested patterns still access and coerce their parent value, so
      // the parent property is a referenced leaf in that case.
      if let Some(pattern) = &prop.pattern
        && !pattern.inner.is_empty()
      {
        pattern.traverse_impl(on_leaf_node, on_enter_node, stack);
      } else {
        on_leaf_node(stack);
      }
      stack.pop();
    }
  }
}

#[derive(Debug, Default)]
pub struct DestructuringAssignmentPropertiesMap {
  inner: FxHashMap<Span, DestructuringAssignmentProperties>,
}

impl DestructuringAssignmentPropertiesMap {
  pub fn add(&mut self, span: Span, props: DestructuringAssignmentProperties) {
    self.inner.entry(span).or_default().extend(props)
  }

  pub fn get(&self, span: &Span) -> Option<&DestructuringAssignmentProperties> {
    self.inner.get(span)
  }
}

pub struct JavascriptParser<'parser> {
  // ===== results =======
  errors: Vec<Diagnostic>,
  warning_diagnostics: Vec<Diagnostic>,
  dependencies: Vec<BoxDependency>,
  presentational_dependencies: Vec<DependencyCodeGenerationRef>,
  // Vec<Box<T: Sized>> makes sense if T is a large type (see #3530, 1st comment).
  // #3530: https://github.com/rust-lang/rust-clippy/issues/3530
  #[allow(clippy::vec_box)]
  blocks: Vec<Box<AsyncDependenciesBlock>>,
  // (child, parent) pairs in insertion order. Top-level blocks have no entry.
  block_parents: Vec<(usize, usize)>,
  // ===== inputs =======
  pub(crate) source: &'parser str,
  pub(crate) ast: Ast<'parser>,
  /// Reusable scratch allocator for parsing eval fragments before cloning into `ast`.
  pub(crate) eval_allocator: Allocator,
  /// Number of nodes in the original module AST; nodes at or above this index belong to eval fragments.
  module_node_count: usize,
  /// Whether the parser is currently evaluating or walking a fragment cloned into `ast`.
  in_fragment: bool,
  pub parse_meta: ParseMeta,
  pub factory_meta: Option<&'parser FactoryMeta>,
  pub build_meta: &'parser mut BuildMeta,
  pub build_info: &'parser mut BuildInfo,
  pub value_cache_versions: &'parser ValueCacheVersions,
  pub resource_data: &'parser ResourceData,
  pub(crate) compiler_options: &'parser CompilerOptions,
  pub(crate) javascript_options: &'parser JavascriptParserOptions,
  pub parser_runtime_requirements: &'parser ParserRuntimeRequirementsData,
  pub module_type: &'parser ModuleType,
  pub(crate) module_layer: Option<&'parser ModuleLayer>,
  pub module_identifier: &'parser ModuleIdentifier,
  /// The drive is owned by the caller and borrowed here for the parser lifetime.
  /// Hot paths hand the drive to a hook while `&mut self` goes to the same hook;
  /// an Rc field could only express that by cloning the handle on every call,
  /// while a reference field is copied out for free.
  pub(crate) plugin_drive: &'parser JavaScriptParserPluginDrive,
  // ===== states =======
  pub(crate) definitions_db: ScopeInfoDB<'parser>,
  /// Root Rspack scope created with the module AST; used to decide whether a
  /// mutated binding is top-level for ESM export value-binding eligibility.
  pub(crate) top_level_definitions: ScopeInfoId,
  pub(crate) top_level_scope: TopLevelScope,
  pub(crate) current_tag_info: Option<TagInfoId>,
  pub in_try: bool,
  pub(crate) in_with: bool,
  pub(crate) terminated: bool,
  pub(crate) in_short_hand: bool,
  pub(crate) in_assignment_pattern: bool,
  pub(crate) in_tagged_template_tag: bool,
  pub(crate) member_write_target: Option<Span>,
  /// The key and whether the object is the call receiver while walking `obj[key]`.
  pub(crate) computed_member: Option<(IdentifierReference, bool)>,
  pub(crate) namespace_keys: Option<FxHashMap<SymbolId, &'parser str>>,
  pub(crate) member_expr_in_optional_chain: bool,
  pub(crate) semicolons: &'parser mut FxHashSet<u32>,
  pub(crate) statement_path: Vec<StatementPath>,
  pub(crate) prev_statement: Option<StatementPath>,
  pub is_esm: bool,
  pub(crate) destructuring_assignment_properties: DestructuringAssignmentPropertiesMap,
  pub(crate) dynamic_import_references: ImportsReferencesState,
  pub(crate) common_js_require_references: RequireReferencesState,
  pub(crate) created_require_references: CreatedRequireReferencesState,
  pub(crate) worker_index: u32,
  pub(crate) parser_exports_state: Option<bool>,
  pub(crate) local_modules: Vec<LocalModule>,
  pub(crate) last_esm_import_order: i32,
  /// Resource identifier built for the import declaration currently being
  /// visited, shared by its side effect dependency and all specifier dependencies.
  pub(crate) last_import_resource_identifier: Option<(NodeId, ResourceIdentifier)>,
  pub(crate) inner_graph: InnerGraphState,
  pub(crate) side_effects_item: Option<SideEffectsBailoutItemWithSpan>,
  pub(crate) is_renaming: Option<Atom>,
  pub(crate) location_advancer: DependencyLocationAdvancer,
  pub(crate) collecting_dependencies_for_block: Option<usize>,
  pub(crate) dependencies_in_branch_guard: Option<FxHashMap<DependencyRange, DependencyId>>,
  pub(crate) current_branch_guard: Option<DependencyBranchGuard>,
  this_free: ThisFreeState,
}

impl<'parser> JavascriptParser<'parser> {
  /// Borrows the parser plugin drive without borrowing the parser itself, so a
  /// hook can take `&mut parser` while the drive stays borrowed.
  #[inline]
  pub(crate) fn plugin_drive(&self) -> &'parser JavaScriptParserPluginDrive {
    self.plugin_drive
  }

  /// Assembles the per-module plugin list and its hook dispatch table.
  ///
  /// The drive is returned by value so the caller owns it for the parser lifetime.
  pub(crate) fn build_plugin_drive(
    compiler_options: &CompilerOptions,
    javascript_options: &JavascriptParserOptions,
    module_type: &ModuleType,
    build_info: &mut BuildInfo,
    parser_plugins: &mut Vec<BoxJavascriptParserPlugin>,
  ) -> JavaScriptParserPluginDrive {
    let mut builtins = parser_plugin::BuiltinPlugins::default();

    if matches!(module_type, ModuleType::JsAuto | ModuleType::JsDynamic) {
      builtins.require_context_dependency =
        Some(parser_plugin::RequireContextDependencyParserPlugin);
      builtins.require_ensure_dependencies_block =
        Some(parser_plugin::RequireEnsureDependenciesBlockParserPlugin);
    }

    if module_type.is_js_auto() || module_type.is_js_esm() {
      let import_meta = javascript_options.import_meta();
      builtins.esm_detection = Some(parser_plugin::ESMDetectionParserPlugin::default());
      builtins.import_meta_context_dependency =
        Some(parser_plugin::ImportMetaContextDependencyParserPlugin {
          webpack_context: import_meta
            .is_known_property_enabled(ImportMetaKnownProperties::WEBPACK_CONTEXT),
          glob: import_meta.is_known_property_enabled(ImportMetaKnownProperties::GLOB),
        });
      if import_meta.is_enabled() {
        builtins.import_meta = Some(parser_plugin::ImportMetaPlugin);
      } else {
        builtins.import_meta_disabled = Some(parser_plugin::ImportMetaDisabledPlugin);
      }

      builtins.esm_import_dependency = Some(parser_plugin::ESMImportDependencyParserPlugin);
      builtins.esm_export_dependency = Some(parser_plugin::ESMExportDependencyParserPlugin);
    }

    if compiler_options.amd.is_some() && (module_type.is_js_auto() || module_type.is_js_dynamic()) {
      builtins.amd_require_dependencies_block =
        Some(parser_plugin::AMDRequireDependenciesBlockParserPlugin);
      builtins.amd_define_dependency = Some(parser_plugin::AMDDefineDependencyParserPlugin);
      builtins.amd = Some(parser_plugin::AMDParserPlugin);
    }

    if module_type.is_js_auto() || module_type.is_js_dynamic() || module_type.is_js_esm() {
      builtins.common_js_imports = Some(parser_plugin::CommonJsImportsParserPlugin);
    }

    if module_type.is_js_auto() || module_type.is_js_dynamic() {
      builtins.common_js = Some(parser_plugin::CommonJsPlugin);
      let commonjs_exports = javascript_options
        .commonjs
        .as_ref()
        .map_or(JavascriptParserCommonjsExportsOption::Enable, |commonjs| {
          commonjs.exports
        });
      if commonjs_exports != JavascriptParserCommonjsExportsOption::Disable {
        builtins.common_js_exports = Some(parser_plugin::CommonJsExportsParserPlugin::new(
          commonjs_exports == JavascriptParserCommonjsExportsOption::SkipInEsm,
        ));
      }
    }

    // NodeStuffPlugin handles __dirname/__filename/global (CJS).
    let handle_cjs =
      (module_type.is_js_auto() || module_type.is_js_dynamic()) && compiler_options.node.is_some();
    if handle_cjs {
      builtins.node_stuff = Some(parser_plugin::NodeStuffPlugin::new(handle_cjs));
    }

    if module_type.is_js_auto() || module_type.is_js_dynamic() || module_type.is_js_esm() {
      builtins.api = Some(parser_plugin::APIPlugin::new(
        compiler_options.output.module,
      ));
      builtins.import = Some(parser_plugin::ImportParserPlugin);
      builtins.worker = Some(parser_plugin::WorkerPlugin::new(
        javascript_options
          .worker
          .as_ref()
          .expect("should have worker"),
      ));
      builtins.override_strict = Some(parser_plugin::OverrideStrictPlugin);
    }

    let inline_exports = compiler_options.optimization.inline_exports;
    if inline_exports {
      build_info.inline_exports = true;
    }
    builtins.const_value = Some(parser_plugin::ConstValuePlugin::new(inline_exports));
    if compiler_options.optimization.inner_graph {
      builtins.inner_graph = Some(parser_plugin::InnerGraphParserPlugin::new(
        compiler_options.experiments.pure_functions,
      ));
    }

    if compiler_options.optimization.side_effects.is_true() {
      builtins.side_effects = Some(parser_plugin::SideEffectsParserPlugin::new(
        compiler_options.experiments.pure_functions,
      ));
    }

    JavaScriptParserPluginDrive::new(std::mem::take(parser_plugins), builtins)
  }

  #[allow(clippy::too_many_arguments)]
  pub fn new(
    source: &'parser str,
    ast: Ast<'parser>,
    semantic: &'parser Semantic<'parser>,
    compiler_options: &'parser CompilerOptions,
    value_cache_versions: &'parser ValueCacheVersions,
    javascript_options: &'parser JavascriptParserOptions,
    plugin_drive: &'parser JavaScriptParserPluginDrive,
    module_identifier: &'parser ModuleIdentifier,
    module_type: &'parser ModuleType,
    module_layer: Option<&'parser ModuleLayer>,
    resource_data: &'parser ResourceData,
    factory_meta: Option<&'parser FactoryMeta>,
    build_meta: &'parser mut BuildMeta,
    build_info: &'parser mut BuildInfo,
    semicolons: &'parser mut FxHashSet<u32>,
    parse_meta: ParseMeta,
    parser_runtime_requirements: &'parser ParserRuntimeRequirementsData,
  ) -> Self {
    let warning_diagnostics: Vec<Diagnostic> = Vec::new();
    let errors = Vec::new();
    // The dependency vectors stay alive for the whole build. Most modules have
    // a handful of dependencies and around seven presentational dependencies.
    // Most have no async blocks, so allocate block storage on the first push.
    let dependencies = Vec::with_capacity(16);
    let blocks = Vec::new();
    let presentational_dependencies = Vec::with_capacity(8);
    let parser_exports_state: Option<bool> = None;
    let module_node_count = ast.node_count();
    let definitions_db = ScopeInfoDB::new(&ast, semantic);
    let top_level_definitions = definitions_db.current_scope();

    Self {
      last_esm_import_order: 0,
      last_import_resource_identifier: None,
      ast,
      eval_allocator: Allocator::new(),
      module_node_count,
      in_fragment: false,
      javascript_options,
      source,
      errors,
      warning_diagnostics,
      dependencies,
      presentational_dependencies,
      blocks,
      in_try: false,
      in_with: false,
      terminated: false,
      in_short_hand: false,
      in_assignment_pattern: false,
      top_level_scope: TopLevelScope::Top,
      is_esm: matches!(module_type, ModuleType::JsEsm),
      in_tagged_template_tag: false,
      member_write_target: None,
      computed_member: None,
      namespace_keys: None,
      definitions_db,
      top_level_definitions,
      plugin_drive,
      resource_data,
      factory_meta,
      build_meta,
      build_info,
      value_cache_versions,
      compiler_options,
      module_type,
      module_layer,
      parser_exports_state,
      worker_index: 0,
      module_identifier,
      member_expr_in_optional_chain: false,
      destructuring_assignment_properties: Default::default(),
      dynamic_import_references: Default::default(),
      common_js_require_references: Default::default(),
      created_require_references: Default::default(),
      semicolons,
      statement_path: Default::default(),
      current_tag_info: None,
      prev_statement: None,
      inner_graph: InnerGraphState::new(),
      parse_meta,
      local_modules: Default::default(),
      side_effects_item: None,
      parser_runtime_requirements,
      is_renaming: None,
      location_advancer: DependencyLocationAdvancer::new(),
      collecting_dependencies_for_block: None,
      block_parents: Vec::new(),
      dependencies_in_branch_guard: None,
      current_branch_guard: None,
      this_free: Default::default(),
    }
  }

  pub fn into_results(mut self) -> Result<ScanDependenciesResult, Vec<Diagnostic>> {
    if self.errors.is_empty() {
      InnerGraphParserPlugin::finalize_dependency_usage(
        &mut self.inner_graph,
        &mut self.dependencies,
        &mut self.blocks,
      );
      // Keep flat indices stable for dependency analysis, then assemble the tree
      // from children to parents while preserving each block's insertion order.
      let mut nested_blocks = vec![Vec::new(); self.blocks.len()];
      let mut blocks = Vec::new();
      for (index, mut block) in self.blocks.into_iter().enumerate().rev() {
        // Drain the indexed adjacency list without moving it out of its parent.
        #[allow(clippy::iter_with_drain)]
        for child in nested_blocks[index].drain(..).rev() {
          block.add_block(child);
        }
        if let Some((_, parent)) = self.block_parents.pop_if(|(child, _)| *child == index) {
          nested_blocks[parent].push(block.into());
        } else {
          blocks.push(block);
        }
      }
      blocks.reverse();
      Ok(ScanDependenciesResult {
        dependencies: self.dependencies,
        blocks,
        presentational_dependencies: self.presentational_dependencies,
        warning_diagnostics: self.warning_diagnostics,
        side_effects_item: self.side_effects_item,
      })
    } else {
      Err(self.errors)
    }
  }

  pub fn add_dependency(&mut self, mut dep: BoxDependency) {
    if let Some(guard) = &self.current_branch_guard {
      guard.bind_dependency(dep.as_mut());
    }
    self.dependencies.push(dep);
  }

  pub fn add_dependencies(&mut self, deps: impl IntoIterator<Item = BoxDependency>) {
    if let Some(guard) = &self.current_branch_guard {
      self.dependencies.extend(deps.into_iter().map(|mut dep| {
        guard.bind_dependency(dep.as_mut());
        dep
      }));
    } else {
      self.dependencies.extend(deps);
    }
  }

  pub fn pop_dependency(&mut self) -> Option<BoxDependency> {
    self.dependencies.pop()
  }

  pub fn next_dependency_idx(&self) -> usize {
    self.dependencies.len()
  }

  pub fn get_dependencies(&self) -> &[BoxDependency] {
    &self.dependencies
  }

  pub fn get_dependency_mut(&mut self, idx: usize) -> Option<&mut (dyn Dependency + 'static)> {
    self.dependencies.get_mut(idx).map(AsMut::as_mut)
  }

  pub fn collect_dependencies_in_branch_guard<T>(
    &mut self,
    f: impl FnOnce(&mut JavascriptParser) -> T,
  ) -> T {
    if self.dependencies_in_branch_guard.is_some() {
      // Keep references from nested tests available when evaluating the outer test.
      return f(self);
    }
    self.dependencies_in_branch_guard = Some(Default::default());
    let result = f(self);
    self.dependencies_in_branch_guard = None;
    result
  }

  pub fn with_branch_guard(&mut self, guard: DependencyBranchGuard, f: impl FnOnce(&mut Self)) {
    let guard = if let Some(old_guard) = &self.current_branch_guard {
      // handle for: if (A) { if (B) { import("./x") } }
      old_guard.clone().and(guard)
    } else {
      guard
    };
    let old_guard = self.current_branch_guard.replace(guard);
    f(self);
    self.current_branch_guard = old_guard;
  }

  pub fn add_presentational_dependency(&mut self, dep: DependencyCodeGenerationRef) {
    self.presentational_dependencies.push(dep);
  }

  pub fn add_presentational_dependencies(
    &mut self,
    deps: impl IntoIterator<Item = DependencyCodeGenerationRef>,
  ) {
    self.presentational_dependencies.extend(deps);
  }

  pub(crate) fn preserve_shorthand_key(&mut self, ident_span: Span) {
    if !self.in_short_hand {
      return;
    }
    let key = &self.ast.source()[ident_span.start as usize..ident_span.end as usize];
    let start = ident_span.real_lo();
    self.add_presentational_dependency(Arc::new(ConstDependency::new(
      (start, start).into(),
      format!("{key}: ").into(),
    )));
  }

  pub fn next_presentational_dependency_idx(&self) -> usize {
    self.presentational_dependencies.len()
  }

  pub fn get_presentational_dependency_mut(
    &mut self,
    idx: usize,
  ) -> Option<&mut (dyn DependencyCodeGeneration + 'static)> {
    Arc::get_mut(self.presentational_dependencies.get_mut(idx)?)
  }

  pub fn next_block_id(&self) -> AsyncDependenciesBlockId {
    AsyncDependenciesBlockId::next(*self.module_identifier, &self.blocks)
  }

  pub fn add_block(&mut self, mut block: Box<AsyncDependenciesBlock>) -> usize {
    debug_assert_eq!(block.identifier(), self.next_block_id());
    let index = self.blocks.len();
    if let Some(parent) = self.collecting_dependencies_for_block {
      self.block_parents.push((index, parent));
    }
    if let Some(guard) = &self.current_branch_guard {
      for dep in block.dependencies_mut() {
        guard.bind_dependency(dep);
      }
    }
    self.blocks.push(block);
    index
  }

  /// Start with the declared dependencies so callback indices include them.
  pub(crate) fn in_block(
    &mut self,
    index: usize,
    mut deps: Vec<BoxDependency>,
    visit: impl FnOnce(&mut Self),
  ) {
    debug_assert!(self.blocks[index].get_dependencies().is_empty());
    if let Some(guard) = &self.current_branch_guard {
      for dep in &mut deps {
        guard.bind_dependency(dep.as_mut());
      }
    }
    let parent = self.collecting_dependencies_for_block.replace(index);
    let previous = std::mem::replace(&mut self.dependencies, deps);
    visit(self);
    let collected = std::mem::replace(&mut self.dependencies, previous);
    self.collecting_dependencies_for_block = parent;
    *self.blocks[index].dependencies_block_mut() = DependenciesBlockData::new(collected, []);
  }

  pub fn get_block_mut(&mut self, idx: usize) -> Option<&mut AsyncDependenciesBlock> {
    self.blocks.get_mut(idx).map(Box::as_mut)
  }

  pub fn add_error(&mut self, error: Diagnostic) {
    self.errors.push(error);
  }

  pub fn add_warning(&mut self, warning: Diagnostic) {
    self.warning_diagnostics.push(warning);
  }

  pub fn add_warnings(&mut self, warnings: impl IntoIterator<Item = Diagnostic>) {
    self.warning_diagnostics.extend(warnings);
  }

  pub fn source(&self) -> &str {
    self.source
  }

  pub fn is_top_level_scope(&self) -> bool {
    matches!(self.top_level_scope, TopLevelScope::Top)
  }

  pub(crate) fn mark_mutated_binding(&mut self, name: Atom) {
    let top_level_definitions = self.top_level_definitions;
    let is_top_level = self
      .get_variable_info(&name)
      .is_some_and(|info| info.declared_scope == top_level_definitions);
    if !is_top_level {
      return;
    }
    // Compatibility renames (e.g. `__webpack_exports__`) are referenced under
    // the renamed identifier, so record that name as well.
    let renamed = self
      .get_tag_data::<NestedRequireData>(&name, NESTED_IDENTIFIER_TAG)
      .map(|data| Atom::from(data.name.as_str()));
    if let Some(renamed) = renamed {
      self.build_info.mutated_bindings.insert(renamed);
    }
    self.build_info.mutated_bindings.insert(name);
  }

  pub fn is_top_level_this(&self) -> bool {
    !matches!(self.top_level_scope, TopLevelScope::False)
  }

  pub fn add_local_module(&mut self, name: &Atom, dep_idx: usize) {
    self.local_modules.push(LocalModule::new(
      name.clone(),
      self.local_modules.len(),
      dep_idx,
    ));
  }

  pub fn get_local_module_mut(&mut self, name: &str) -> Option<&mut LocalModule> {
    self.local_modules.iter_mut().find(|m| m.get_name() == name)
  }

  pub fn is_asi_position(&self, pos: u32) -> bool {
    let curr_path = self.statement_path.last().expect("Should in statement");
    if curr_path.span().end == pos && self.semicolons.contains(&pos) {
      true
    } else if curr_path.start == pos
      && let Some(prev) = &self.prev_statement
      && self.semicolons.contains(&prev.span().end)
    {
      true
    } else {
      false
    }
  }

  pub fn needs_space_before(&self, pos: u32) -> bool {
    pos
      .checked_sub(1)
      .and_then(|index| self.source.as_bytes().get(index as usize))
      .is_some_and(|&byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
      })
  }

  pub fn set_asi_position(&mut self, pos: u32) -> bool {
    self.semicolons.insert(pos)
  }

  pub fn unset_asi_position(&mut self, pos: u32) -> bool {
    self.semicolons.remove(&pos)
  }

  pub fn is_statement_level_expression(&self, expr_span: Span) -> bool {
    let Some(curr_path) = self.statement_path.last() else {
      return false;
    };
    curr_path.span() == expr_span
  }

  pub fn get_module_layer(&self) -> Option<&ModuleLayer> {
    self.module_layer
  }

  /// The source order assigned to the import declaration currently being
  /// visited by `import_specifier` parser hooks.
  pub fn current_esm_import_order(&self) -> i32 {
    self.last_esm_import_order
  }

  pub fn get_variable_info<'key>(
    &mut self,
    name: impl Into<AtomRef<'key>>,
  ) -> Option<VariableInfo<'_>> {
    let state = self.definitions_db.resolve(name)?;
    Some(self.definitions_db.expect_get_variable(state))
  }

  fn get_tag_data_by_id<Data: TagInfoData>(
    &self,
    tag_info_id: TagInfoId,
    tag: &'static str,
  ) -> Option<&Data> {
    let mut cur = Some(tag_info_id);

    while let Some(cur_id) = cur {
      let cur_tag_info = self.definitions_db.expect_get_tag_info(cur_id);
      if cur_tag_info.tag == tag {
        return cur_tag_info
          .data
          .as_deref()
          .map(|data| TagInfoData::downcast_ref(data));
      }
      cur = cur_tag_info.next;
    }

    None
  }

  fn get_tag_data_mut_by_id<Data: TagInfoData>(
    &mut self,
    tag_info_id: TagInfoId,
    tag: &'static str,
  ) -> Option<&mut Data> {
    let mut cur = Some(tag_info_id);

    while let Some(cur_id) = cur {
      let cur_tag_info = self.definitions_db.expect_get_tag_info(cur_id);
      if cur_tag_info.tag == tag {
        return self
          .definitions_db
          .expect_get_mut_tag_info(cur_id)
          .data
          .as_deref_mut()
          .map(|data| TagInfoData::downcast_mut(data));
      }
      cur = cur_tag_info.next;
    }

    None
  }

  pub fn get_tag_data<'key, Data: TagInfoData>(
    &mut self,
    name: impl Into<AtomRef<'key>>,
    tag: &'static str,
  ) -> Option<&Data> {
    self
      .get_variable_info(name)
      .and_then(|variable_info| variable_info.tag_info)
      .and_then(|tag_info_id| self.get_tag_data_by_id(tag_info_id, tag))
  }

  pub fn get_tag_data_mut<'key, Data: TagInfoData>(
    &mut self,
    name: impl Into<AtomRef<'key>>,
    tag: &'static str,
  ) -> Option<&mut Data> {
    self
      .get_variable_info(name)
      .and_then(|variable_info| variable_info.tag_info)
      .and_then(|tag_info_id| self.get_tag_data_mut_by_id(tag_info_id, tag))
  }

  pub fn get_variable_tag_data<Data: TagInfoData>(
    &self,
    state: BindingState,
    tag: &'static str,
  ) -> Option<&Data> {
    self
      .definitions_db
      .expect_get_variable(state)
      .tag_info
      .and_then(|tag_info_id| self.get_tag_data_by_id(tag_info_id, tag))
  }

  pub fn get_free_info_from_variable<'a>(
    &'a mut self,
    name: impl Into<AtomRef<'a>>,
  ) -> Option<NameInfo<'a>> {
    let name = name.into();
    let Some(info) = self.get_variable_info(name) else {
      return Some(NameInfo {
        name: name.as_str(),
        info: None,
      });
    };
    let name = info.name?;
    if !info.is_free() {
      return None;
    }
    Some(NameInfo {
      name: name.as_str(),
      info: Some(info),
    })
  }

  pub fn get_name_info_from_variable<'a>(
    &'a mut self,
    name: impl Into<AtomRef<'a>>,
  ) -> Option<NameInfo<'a>> {
    let name = name.into();
    let Some(info) = self.get_variable_info(name) else {
      return Some(NameInfo {
        name: name.as_str(),
        info: None,
      });
    };
    let name = info.name?;
    if !info.is_free() && !info.is_tagged() {
      return None;
    }
    Some(NameInfo {
      name: name.as_str(),
      info: Some(info),
    })
  }

  /// Resolves a member-chain root for alias- and tag-aware hook dispatch.
  fn get_name_info_from_root(&mut self, root: Expr) -> Option<NameInfo<'_>> {
    let ExprData::IdentifierReference(identifier) = self.ast.expr_data(root) else {
      return self.get_name_info_from_variable(root.get_root_name(&self.ast)?);
    };
    let Some(state) = self.resolve_identifier(identifier) else {
      let ast = self.ast();
      return Some(NameInfo {
        name: ast.get_utf8(identifier.name(ast)),
        info: None,
      });
    };
    let info = self.definitions_db.expect_get_variable(state);
    if !info.is_free() && !info.is_tagged() {
      return None;
    }
    Some(NameInfo {
      name: info.name?,
      info: Some(info),
    })
  }

  /// Captures a variable's current binding state, or keeps its free name for an alias.
  pub(crate) fn get_variable_alias(&mut self, name: Atom) -> ExportedVariableInfo {
    self
      .get_variable_info(&name)
      .map(|info| ExportedVariableInfo::VariableInfo(info.binding_state()))
      .unwrap_or(ExportedVariableInfo::Name(name))
  }

  pub fn set_variable(&mut self, name: Atom, variable: ExportedVariableInfo) {
    let scope_id = self.definitions_db.current_scope();
    match variable {
      ExportedVariableInfo::Name(variable) => {
        if name == variable {
          self.definitions_db.delete(scope_id, &name);
        } else {
          // Preserve the original declaration scope when overlaying a FREE
          // alias (e.g. `var current = URL` inside a block). Otherwise
          // mark_mutated_binding would treat later assignments as non-top-level.
          let declared_scope = self
            .definitions_db
            .resolve(&name)
            .map_or(scope_id, |state| {
              self
                .definitions_db
                .expect_get_variable(state)
                .declared_scope
            });
          let variable = VariableInfo::create(
            &mut self.definitions_db,
            declared_scope,
            Some(variable),
            VariableInfoFlags::FREE,
            None,
          );
          self.definitions_db.set(scope_id, name, variable);
        }
      }
      ExportedVariableInfo::VariableInfo(variable) => {
        self.definitions_db.set(scope_id, name, variable);
      }
    }
  }

  fn undefined_variable(&mut self, name: &Atom) {
    self
      .definitions_db
      .delete(self.definitions_db.current_scope(), name)
  }

  pub fn tag_variable<Data: TagInfoData>(
    &mut self,
    name: Atom,
    tag: &'static str,
    data: Option<Data>,
  ) {
    self.tag_variable_impl(name, tag, data.map(TagInfoData::into_any), None);
  }

  pub fn tag_variable_with_flags<Data: TagInfoData>(
    &mut self,
    name: Atom,
    tag: &'static str,
    data: Option<Data>,
    flags: VariableInfoFlags,
  ) {
    self.tag_variable_impl(name, tag, data.map(TagInfoData::into_any), Some(flags));
  }

  pub fn tag_variable_without_data(&mut self, name: Atom, tag: &'static str) {
    self.tag_variable_impl(name, tag, None, None);
  }

  fn tag_variable_impl(
    &mut self,
    name: Atom,
    tag: &'static str,
    data: Option<Box<dyn anymap::CloneAny>>,
    flags: Option<VariableInfoFlags>,
  ) {
    let flags = flags.unwrap_or(VariableInfoFlags::TAGGED);
    let resolution = self.definitions_db.resolve_with_symbol(&name);
    self.tag_variable_resolved(name, tag, data, flags, resolution);
  }

  /// Attaches a tag using an immediate binding lookup, preserving aliases and scope restoration.
  pub(crate) fn tag_variable_resolved(
    &mut self,
    name: Atom,
    tag: &'static str,
    data: Option<Box<dyn anymap::CloneAny>>,
    flags: VariableInfoFlags,
    (state, symbol): (Option<BindingState>, Option<SymbolBinding>),
  ) {
    let scope = self.definitions_db.current_scope();
    let new_info =
      if let Some(old_info) = state.map(|state| self.definitions_db.expect_get_variable(state)) {
        if let Some(old_tag_info) = old_info.tag_info {
          let declared_scope = old_info.declared_scope;
          // FIXME: remove `.clone`
          let name = old_info.name.cloned();
          let flags = old_info.flags | flags;
          let tag_info = Some(TagInfo::create(
            &mut self.definitions_db,
            tag,
            data,
            Some(old_tag_info),
          ));
          VariableInfo::create(
            &mut self.definitions_db,
            declared_scope,
            name,
            flags,
            tag_info,
          )
        } else {
          let declared_scope = old_info.declared_scope;
          let tag_info = Some(TagInfo::create(&mut self.definitions_db, tag, data, None));
          VariableInfo::create(
            &mut self.definitions_db,
            declared_scope,
            Some(name.clone()),
            flags,
            tag_info,
          )
        }
      } else {
        let tag_info = Some(TagInfo::create(&mut self.definitions_db, tag, data, None));
        VariableInfo::create(
          &mut self.definitions_db,
          scope,
          Some(name.clone()),
          flags,
          tag_info,
        )
      };
    self
      .definitions_db
      .set_resolved(scope, name, new_info, Some(symbol));
  }

  fn _get_member_expression_info(
    &mut self,
    object: Expr,
    members: RawMembers,
    allowed_types: AllowedMemberTypes,
  ) -> Option<MemberExpressionInfo> {
    match self.ast.expr_data(object) {
      ExprData::CallExpression(expr) => {
        if !allowed_types.contains(AllowedMemberTypes::CallExpression) {
          return None;
        }
        let ast = self.ast();
        let callee = expr.callee(ast);
        let (root, root_members) = if let Some(member) = callee.as_member_expression(ast) {
          let extracted = self.extract_member_expression_chain_raw(Expr::MemberExpression(member));
          (extracted.object, extracted.members)
        } else {
          (callee, RawMembers::new())
        };
        let NameInfo {
          name: resolved_root,
          info: root_info,
        } = self.get_name_info_from_root(root)?;
        let root_info = root_info.map_or_else(
          || ExportedVariableInfo::Name(Atom::from(resolved_root)),
          |i| ExportedVariableInfo::VariableInfo(i.binding_state()),
        );

        let ast = self.ast();
        let root_members = root_members
          .iter()
          .rev()
          .map(|member| member.atom(ast))
          .collect();
        let (mut members, mut members_optionals, mut member_ranges) =
          materialize_members(ast, &members);
        members.reverse();
        members_optionals.reverse();
        member_ranges.reverse();
        Some(MemberExpressionInfo::Call(CallExpressionInfo {
          call: expr,
          root_info,
          callee_members: root_members,
          members,
          members_optionals,
          member_ranges,
        }))
      }
      ExprData::MetaProperty(_)
      | ExprData::IdentifierReference(_)
      | ExprData::ThisExpression(_) => {
        if !allowed_types.contains(AllowedMemberTypes::Expression) {
          return None;
        }
        let NameInfo {
          name: resolved_root,
          info: root_info,
        } = self.get_name_info_from_root(object)?;
        let resolved_root_atom = Atom::from(resolved_root);
        let root_info = root_info.map_or_else(
          || ExportedVariableInfo::Name(resolved_root_atom.clone()),
          |i| ExportedVariableInfo::VariableInfo(i.binding_state()),
        );

        let ast = self.ast();
        let (mut members, mut members_optionals, mut member_ranges) =
          materialize_members(ast, &members);
        let name = object_and_members_to_name(resolved_root_atom.as_str(), &members);
        members.reverse();
        members_optionals.reverse();
        member_ranges.reverse();
        Some(MemberExpressionInfo::Expression(ExpressionExpressionInfo {
          name,
          root_info,
          members,
          members_optionals,
          member_ranges,
        }))
      }
      _ => None,
    }
  }

  pub fn get_member_expression_info_from_expr(
    &mut self,
    expr: Expr,
    allowed_types: AllowedMemberTypes,
  ) -> Option<MemberExpressionInfo> {
    match self.ast.expr_data(expr) {
      ExprData::MemberExpression(_) | ExprData::ChainExpression(_) => {
        self.get_member_expression_info(expr, allowed_types)
      }
      _ => self._get_member_expression_info(expr, RawMembers::new(), allowed_types),
    }
  }

  pub fn get_member_expression_info(
    &mut self,
    expr: Expr,
    allowed_types: AllowedMemberTypes,
  ) -> Option<MemberExpressionInfo> {
    let RawExtractedMemberExpressionChainData { object, members } =
      self.extract_member_expression_chain_raw(expr);
    self._get_member_expression_info(object, members, allowed_types)
  }

  pub fn extract_member_expression_chain(&self, expr: Expr) -> ExtractedMemberExpressionChainData {
    let RawExtractedMemberExpressionChainData { object, members } =
      self.extract_member_expression_chain_raw(expr);
    let (members, members_optionals, member_ranges) = materialize_members(&self.ast, &members);
    ExtractedMemberExpressionChainData {
      object,
      members,
      members_optionals,
      member_ranges,
    }
  }

  fn extract_member_expression_chain_raw(
    &self,
    expr: Expr,
  ) -> RawExtractedMemberExpressionChainData {
    let ast = self.ast();
    let mut object = expr;
    let mut members = RawMembers::new();
    let mut in_optional_chain = self.member_expr_in_optional_chain;
    loop {
      match ast.expr_data(object) {
        ExprData::MemberExpression(expr) => {
          let property = expr.property(ast);
          if expr.computed(ast) {
            let property_data = ast.property_key_data(property);
            if !member_property_key_data_can_be_atom(ast, property_data) {
              break;
            }
          } else if property.as_identifier_name(ast).is_none() {
            break;
          }
          let member_object = expr.object(ast);
          members.push(RawMember {
            node: expr,
            optional: in_optional_chain || expr.optional(ast),
          });
          object = member_object;
          in_optional_chain = false;
        }
        ExprData::ChainExpression(expr) => {
          let expression = expr.expression(ast);
          if let Some(member) = expression.as_member_expression(ast) {
            in_optional_chain = member.optional(ast);
            object = Expr::MemberExpression(member);
          } else {
            break;
          }
        }
        _ => break,
      }
    }
    RawExtractedMemberExpressionChainData { object, members }
  }

  fn enter_ident<F>(&mut self, ident: BindingIdentifier, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str),
  {
    let name = self.ast.get_utf8(ident.name(&self.ast));
    if self.in_assignment_pattern {
      self.mark_mutated_binding(Atom::from(name));
    }
    let drive = self.plugin_drive();
    // Declaration hooks inspect the declared name, even when its semantic
    // binding is already initialized as a normal local variable.
    if !drive
      .pattern(self, PatternIdentifier::Binding(ident), name)
      .unwrap_or_default()
    {
      on_ident(self, ident, name);
    }
  }

  fn enter_array_pattern<F>(&mut self, array_pat: ArrayPattern, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    let elements = array_pat.elements(&self.ast);
    let rest = array_pat.rest(&self.ast);
    self.for_each_some_node(elements, |this, element| {
      this.enter_pattern(PatRef::Borrowed(element), on_ident);
    });
    if let Some(rest) = rest {
      self.enter_rest_pattern(rest, on_ident);
    }
  }

  fn enter_assignment_pattern<F>(&mut self, assign: AssignmentPattern, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    let left = assign.left(&self.ast);
    self.enter_pattern(PatRef::Borrowed(left), on_ident);
  }

  fn enter_object_pattern<F>(&mut self, object: ObjectPattern, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    let properties = object.properties(&self.ast);
    let rest = object.rest(&self.ast);
    self.for_each_node(properties, |this, property| {
      let value = property.value(&this.ast);
      let shorthand = property.shorthand(&this.ast);
      let old = this.in_short_hand;
      if shorthand {
        this.in_short_hand = true;
      }
      this.enter_pattern(PatRef::Borrowed(value), on_ident);
      this.in_short_hand = old;
    });
    if let Some(rest) = rest {
      self.enter_rest_pattern(rest, on_ident);
    }
  }

  fn enter_rest_pattern<F>(&mut self, rest: BindingRestElement, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    let arg = rest.argument(&self.ast);
    self.enter_pattern(PatRef::Borrowed(arg), on_ident)
  }

  pub(crate) fn enter_pattern<F>(&mut self, pattern: PatRef, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    match self.ast.binding_pattern_data(pattern.as_pat()) {
      BindingPatternData::BindingIdentifier(ident) => self.enter_ident(ident, on_ident),
      BindingPatternData::ArrayPattern(array) => self.enter_array_pattern(array, on_ident),
      BindingPatternData::AssignmentPattern(assign) => {
        self.enter_assignment_pattern(assign, on_ident)
      }
      BindingPatternData::ObjectPattern(object) => self.enter_object_pattern(object, on_ident),
      BindingPatternData::BindingRestElement(rest) => self.enter_rest_pattern(rest, on_ident),
      BindingPatternData::SimpleAssignmentTarget(_) => (),
    }
  }

  fn enter_patterns<I, F>(&mut self, patterns: I, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
    I: Iterator<Item = PatRef>,
  {
    for pattern in patterns {
      self.enter_pattern(pattern, on_ident);
    }
  }

  fn enter_optional_chain<C, M, R>(
    &mut self,
    expr: swc_next_ecma_ast::ChainExpression,
    on_call: C,
    on_member: M,
  ) -> R
  where
    C: FnOnce(&mut Self, CallExpression) -> R,
    M: FnOnce(&mut Self, MemberExpression) -> R,
  {
    let member_expr_in_optional_chain = self.member_expr_in_optional_chain;
    let ast = self.ast();
    let expression = expr.expression(ast);
    let ret = if let Some(call) = expression.as_call_expression(ast) {
      if call.callee(ast).is_member_expression(ast) {
        self.member_expr_in_optional_chain = call.optional(ast);
      }
      on_call(self, call)
    } else if let Some(member) = expression.as_member_expression(ast) {
      self.member_expr_in_optional_chain = member.optional(ast);
      on_member(self, member)
    } else {
      unreachable!("chain expression must contain a call or member expression")
    };
    self.member_expr_in_optional_chain = member_expr_in_optional_chain;
    ret
  }

  fn enter_declaration<F>(&mut self, decl: Decl, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    let ast = self.ast();
    match ast.decl_data(decl) {
      DeclData::Class(class) => {
        if let Some(id) = class.id(ast) {
          self.enter_ident(id, on_ident);
        }
      }
      DeclData::Function(function) => {
        if let Some(id) = function.id(ast) {
          self.enter_ident(id, on_ident);
        }
      }
      DeclData::VariableDeclaration(variable) => {
        let declarators = variable.declarators(ast);
        self.for_each_node(declarators, |this, declarator| {
          let id = declarator.id(&this.ast);
          this.enter_pattern(PatRef::Borrowed(id), on_ident);
        });
      }
      _ => (),
    }
  }

  fn enter_statement<S, H, F>(&mut self, span: Span, statement: S, call_hook: H, on_statement: F)
  where
    S: Copy,
    H: FnOnce(&mut Self, S) -> bool,
    F: FnOnce(&mut Self, S),
  {
    self.statement_path.push(span.into());
    if call_hook(self, statement) {
      self.prev_statement = self.statement_path.pop();
      return;
    }
    on_statement(self, statement);
    self.prev_statement = self.statement_path.pop();
  }

  pub fn enter_destructuring_assignment(
    &mut self,
    pattern: ObjectPattern,
    expr: Expr,
  ) -> Option<Expr> {
    let ast = self.ast();
    let drive = self.plugin_drive();
    let expr = if let Some(await_expr) = expr.as_await_expression(ast) {
      await_expr.argument(ast)
    } else {
      expr
    };
    let destructuring = if let Some(assign) = expr.as_assignment_expression(ast)
      && let Some(obj_pat) = assign.left(ast).as_object_assignment_target(ast)
    {
      let right = assign.right(ast);
      self.enter_destructuring_assignment(obj_pat, right)
    } else {
      let can_collect = drive
        .can_collect_destructuring_assignment_properties(self, expr)
        .unwrap_or_default();
      can_collect.then_some(expr)
    };
    let destructuring_span = destructuring.map(|destructuring| destructuring.span(&self.ast));
    if let Some(destructuring_span) = destructuring_span
      && let Some(keys) =
        self.collect_destructuring_assignment_properties_from_object_pattern(pattern)
    {
      self
        .destructuring_assignment_properties
        .add(destructuring_span, keys);
    }
    destructuring
  }

  pub fn walk_program(&mut self, program: Program) {
    let drive = self.plugin_drive();
    if drive.program(self, program).is_none() {
      let ast = self.ast();
      let body = program.body(ast);
      // A directive is not in `body`, but it precedes the first statement.
      let directive = ast.nodes(program.directives(ast)).last();
      let prev = directive.map(|it| it.span(ast).into());
      if matches!(ast.source_type(), SourceType::Module) {
        self.set_strict(true);
        self.prev_statement = prev;
        self.module_pre_walk_module_items(body);
      } else {
        self.detect_mode(program);
      }
      self.prev_statement = prev;
      self.pre_walk_module_items(body);
      self.prev_statement = prev;
      self.block_pre_walk_module_items(body);
      self.prev_statement = prev;
      self.walk_module_items(body);
    }
    drive.finish(self);
  }

  pub(crate) fn set_strict(&mut self, value: bool) {
    let current_scope = self
      .definitions_db
      .expect_get_mut_scope(self.definitions_db.current_scope());
    current_scope.is_strict = value;
  }

  pub fn detect_mode(&mut self, program: Program) {
    // Semantic can rule out strict directives; module classification still follows Rspack.
    if self.is_strict()
      || self.active_semantic().is_some_and(|semantic| {
        !semantic
          .scope(self.definitions_db.semantic_scope)
          .flags
          .contains(ScopeFlags::STRICT)
      })
    {
      return;
    }
    let ast = self.ast();
    let has_use_strict = ast
      .nodes(program.directives(ast))
      .any(|directive| ast.get_utf8(directive.value(ast)) == "use strict");
    if has_use_strict {
      self.set_strict(true);
    }
  }

  pub fn is_strict(&mut self) -> bool {
    let scope = self
      .definitions_db
      .expect_get_scope(self.definitions_db.current_scope());
    scope.is_strict
  }

  pub fn is_variable_defined<'key>(&mut self, name: impl Into<AtomRef<'key>>) -> bool {
    let Some(info) = self.get_variable_info(name) else {
      return false;
    };
    !info.is_free()
  }

  /// Borrows the current AST.
  #[inline]
  pub fn ast(&self) -> &Ast<'parser> {
    &self.ast
  }

  /// Returns the span of `node` in the current AST.
  #[inline]
  pub fn span(&self, node: impl GetSpan) -> Span {
    node.span(&self.ast)
  }

  /// Comments attached to the module AST. Evaluated fragments have no comments.
  #[inline]
  pub fn comments(&self) -> RspackComments<'_> {
    if self.in_fragment {
      RspackComments::default()
    } else {
      RspackComments::from_ast(&self.ast)
    }
  }

  /// Whether the parser is currently visiting an evaluated fragment cloned into `ast`.
  #[inline]
  pub fn is_in_fragment(&self) -> bool {
    self.in_fragment
  }

  /// Visits each node in a `SubRange` without holding a borrow of `self.ast` across iterations.
  #[inline]
  pub fn for_each_node<T: AstNode>(&mut self, range: SubRange<T>, mut f: impl FnMut(&mut Self, T)) {
    for id in range.iter() {
      let node = self.ast.get_node_in_sub_range(id);
      f(self, node);
    }
  }

  /// Visits each present node in a `SubRange<Option<T>>` without holding a borrow of `self.ast`.
  #[inline]
  pub fn for_each_some_node<T: AstNode>(
    &mut self,
    range: SubRange<Option<T>>,
    mut f: impl FnMut(&mut Self, T),
  ) {
    for id in range.iter() {
      if let Some(node) = self.ast.get_node_in_sub_range(id) {
        f(self, node);
      }
    }
  }

  /// Returns whether `f` returns `true` for any node in `range`.
  #[inline]
  pub fn any_node<T: AstNode>(
    &mut self,
    range: SubRange<T>,
    mut f: impl FnMut(&mut Self, T) -> bool,
  ) -> bool {
    for id in range.iter() {
      let node = self.ast.get_node_in_sub_range(id);
      if f(self, node) {
        return true;
      }
    }
    false
  }

  /// Returns whether `f` returns `true` for all nodes in `range`.
  #[inline]
  pub fn all_nodes<T: AstNode>(
    &mut self,
    range: SubRange<T>,
    mut f: impl FnMut(&mut Self, T) -> bool,
  ) -> bool {
    for id in range.iter() {
      let node = self.ast.get_node_in_sub_range(id);
      if !f(self, node) {
        return false;
      }
    }
    true
  }

  /// Returns whether `f` returns `true` for all present nodes in `range`.
  #[inline]
  pub fn all_some_nodes<T: AstNode>(
    &mut self,
    range: SubRange<Option<T>>,
    mut f: impl FnMut(&mut Self, T) -> bool,
  ) -> bool {
    for id in range.iter() {
      if let Some(node) = self.ast.get_node_in_sub_range(id)
        && !f(self, node)
      {
        return false;
      }
    }
    true
  }

  /// Visits each formal parameter pattern and its optional default initializer.
  pub(crate) fn for_each_formal_parameter(
    &mut self,
    params: FormalParameters,
    mut f: impl FnMut(&mut Self, BindingPattern, Option<Expr>),
  ) {
    let items = params.items(&self.ast);
    let rest = params.rest(&self.ast);
    for id in items.iter() {
      let item = self.ast.get_node_in_sub_range(id);
      let Some(parameter) = item.as_formal_parameter(&self.ast) else {
        continue;
      };
      let pattern = estree::formal_parameter_pattern(&self.ast, parameter.pattern(&self.ast));
      let initializer = parameter.initializer(&self.ast);
      f(self, pattern, initializer);
    }
    if let Some(rest) = rest {
      let pattern = estree::formal_parameter_pattern(&self.ast, rest.argument(&self.ast));
      f(self, pattern, None);
    }
  }

  /// Only the module AST has semantic data. Fragment node IDs must not index it.
  #[inline]
  pub fn active_semantic(&self) -> Option<&'parser Semantic<'parser>> {
    (!self.in_fragment).then(|| self.definitions_db.module_semantic())
  }

  #[inline]
  pub(crate) fn is_fragment_node(&self, node: NodeId) -> bool {
    node.index() >= self.module_node_count
  }

  #[inline]
  pub(crate) fn with_fragment<T>(
    &mut self,
    is_fragment: bool,
    f: impl FnOnce(&mut Self) -> T,
  ) -> T {
    let previous = std::mem::replace(&mut self.in_fragment, is_fragment);
    let result = f(self);
    self.in_fragment = previous;
    result
  }

  /// Fragment identifiers fall back to name lookup in the caller's scope.
  #[inline]
  fn identifier_resolution(&self, identifier: IdentifierReference) -> IdentifierResolution {
    let Some(semantic) = self.active_semantic() else {
      return IdentifierResolution::Name;
    };
    let Some(reference) = semantic.reference_of(identifier.node_id()) else {
      return IdentifierResolution::Name;
    };
    match semantic.reference(reference).symbol {
      Some(symbol) => IdentifierResolution::Symbol(symbol),
      None => IdentifierResolution::Unresolved,
    }
  }

  #[inline]
  pub(crate) fn resolve_identifier(
    &mut self,
    identifier: IdentifierReference,
  ) -> Option<BindingState> {
    let resolution = self.identifier_resolution(identifier);
    self.resolve_identifier_with_resolution(identifier, resolution)
  }

  #[inline]
  fn resolve_identifier_with_resolution(
    &mut self,
    identifier: IdentifierReference,
    resolution: IdentifierResolution,
  ) -> Option<BindingState> {
    self
      .definitions_db
      .resolve_identifier(&self.ast, identifier, resolution)
  }

  pub(crate) fn resolve_binding(
    &mut self,
    identifier: BindingIdentifier,
  ) -> (Option<BindingState>, Option<SymbolBinding>) {
    let symbol = self
      .active_semantic()
      .and_then(|semantic| semantic.symbol_of(identifier.node_id()));
    self
      .definitions_db
      .resolve_binding(&self.ast, identifier, symbol)
  }
}

impl<'parser> JavascriptParser<'parser> {
  pub fn evaluate_expression(&mut self, expr: Expr) -> BasicEvaluatedExpression<'parser> {
    let is_fragment = self.is_fragment_node(expr.node_id());
    if is_fragment != self.in_fragment {
      return self.with_fragment(is_fragment, |this| this.evaluate_expression(expr));
    }
    let span = expr.span(&self.ast);
    match self.evaluating(expr) {
      Some(evaluated) => evaluated.with_expression(Some(expr)),
      None => BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi())
        .with_expression(Some(expr)),
    }
  }

  pub fn evaluate<T: Display>(
    &mut self,
    source: String,
    error_title: T,
  ) -> Option<BasicEvaluatedExpression<'parser>> {
    eval::eval_source(self, source, error_title.to_string())
  }

  // same as `JavascriptParser._initializeEvaluating` in webpack
  // FIXME: should mv it to plugin(for example `parse.hooks.evaluate for`)
  fn evaluating(&mut self, expr: Expr) -> Option<BasicEvaluatedExpression<'parser>> {
    let ast = self.ast();
    match ast.expr_data(expr) {
      ExprData::TemplateLiteral(tpl) => eval::eval_tpl_expression(self, tpl),
      ExprData::TaggedTemplateExpression(tagged_tpl) => {
        eval::eval_tagged_tpl_expression(self, tagged_tpl)
      }
      ExprData::StringLiteral(_)
      | ExprData::NumericLiteral(_)
      | ExprData::BigIntLiteral(_)
      | ExprData::BooleanLiteral(_)
      | ExprData::NullLiteral(_)
      | ExprData::RegExpLiteral(_) => eval::eval_lit_expr(ast, expr),
      ExprData::ConditionalExpression(cond) => eval::eval_cond_expression(self, cond),
      ExprData::UnaryExpression(unary) => eval::eval_unary_expression(self, unary),
      ExprData::BinaryExpression(binary) => eval::eval_binary_expression(self, binary),
      ExprData::LogicalExpression(logical) => eval::eval_logical_expression(self, logical),
      ExprData::ArrayExpression(array) => eval::eval_array_expression(self, array),
      ExprData::NewExpression(new) => eval::eval_new_expression(self, new),
      ExprData::CallExpression(call) => eval::eval_call_expression(self, call),
      ExprData::ChainExpression(chain) => {
        let inner = chain.expression(ast);
        match ast.expr_data(inner) {
          ExprData::CallExpression(call) => eval::eval_call_expression(self, call),
          ExprData::MemberExpression(member) => eval::eval_member_expression(self, member, expr),
          _ => None,
        }
      }
      ExprData::MemberExpression(member) => eval::eval_member_expression(self, member, expr),
      ExprData::IdentifierReference(ident) => {
        let span = ident.span(ast);
        let name = ast.get_utf8(ident.name(ast));
        let drive = self.plugin_drive();
        let resolution = self.identifier_resolution(ident);
        let evaluate = |parser: &mut Self, name: &str| {
          drive.evaluate_identifier(parser, name, None, span.real_lo(), span.real_hi())
        };
        let state = self.resolve_identifier_with_resolution(ident, resolution);
        let result = if let Some(state) = state {
          call_hooks_name::call_hooks_info(state, self, evaluate)
        } else if name == "undefined" {
          (!self.in_with).then(|| eval::evaluate_to_undefined(span.real_lo(), span.real_hi()))
        } else {
          evaluate(self, name)
        };
        result.or_else(|| {
          // Hooks can change binding state, but not this AST's resolution.
          let state = self.resolve_identifier_with_resolution(ident, resolution);
          if matches!(state, Some(BindingState::Normal(_))) {
            return None;
          }
          let info = state.map(|state| self.definitions_db.expect_get_variable(state));
          if let Some(info) = info {
            if let Some(name) = info.name
              && (info.is_free() || info.is_tagged())
            {
              let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
              eval.set_identifier(
                name.to_owned(),
                ExportedVariableInfo::VariableInfo(info.binding_state()),
                None,
              );
              Some(eval)
            } else {
              None
            }
          } else {
            let name = Atom::from(name);
            let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
            eval.set_identifier(name.clone(), ExportedVariableInfo::Name(name), None);
            Some(eval)
          }
        })
      }
      ExprData::ThisExpression(this) => {
        let span = this.span(ast);
        let drive = self.plugin_drive();
        let default_eval = || {
          let mut eval = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
          eval.set_identifier(
            "this".into(),
            ExportedVariableInfo::Name("this".into()),
            None,
          );
          Some(eval)
        };
        let Some(info) = self.get_variable_info("this") else {
          // use `ident.sym` as fallback for global variable(or maybe just a undefined variable)
          return drive
            .evaluate_identifier(self, "this", None, span.real_lo(), span.real_hi())
            .or_else(default_eval);
        };
        if let Some(name) = info.name
          && (info.is_free() || info.is_tagged())
        {
          let name = name.clone();
          return drive
            .evaluate_identifier(self, &name, None, span.real_lo(), span.real_hi())
            .or_else(default_eval);
        }
        None
      }
      _ => None,
    }
  }

  pub fn to_dependency_location(&mut self, range: DependencyRange) -> Option<DependencyLocation> {
    self
      .location_advancer
      .compute_dependency_location(self.source, range)
  }
}
