use rspack_intern::AtomRef;
use rspack_util::{SpanExt, swc::AstSubRangeExt};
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
use rspack_cacheable::{
  cacheable,
  with::{AsCacheable, AsOption, AsPreset, AsVec},
};
use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, BuildInfo, BuildMeta, CompilerOptions, ConstDependency,
  DependenciesBlock, Dependency, DependencyCodeGeneration, DependencyCodeGenerationRef,
  DependencyId, DependencyLocation, DependencyRange, EvaluatedInlinableValue, FactoryMeta,
  ImportMetaKnownProperties, JavascriptParserCommonjsExportsOption, JavascriptParserOptions,
  ModuleIdentifier, ModuleLayer, ModuleType, ParseMeta, ResourceData, ResourceIdentifier,
  SideEffectsBailoutItemWithSpan, ValueCacheVersions,
};
use rspack_error::{Diagnostic, Result};
use rspack_util::fx_hash::FxIndexSet;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use swc_next_ecma_ast::{
  ArrayPattern, AssignmentPattern, Ast, BindingIdentifier, BindingPattern, BindingPatternData,
  BindingRestElement, CallExpression, Decl, DeclData, Expr, ExprData, GetSpan, IdentifierReference,
  MemberExpression, MetaProperty, NodeId, ObjectPattern, Program, PropertyKey, PropertyKeyData,
  SourceType, Span, ThisExpression,
};
pub(crate) use walk_this::{is_this_free_function, is_this_free_function_expression};

use crate::{
  Atom, BoxJavascriptParserPlugin,
  dependency::{DependencyBranchGuard, local_module::LocalModule},
  parser_and_generator::ParserRuntimeRequirementsData,
  parser_plugin::{
    self, ConstValueData, CreatedRequireReferencesState, INLINABLE_CONST_TAG,
    ImportsReferencesState, InnerGraphParserPlugin, JavaScriptParserPluginDrive,
    JavascriptParserPlugin, NESTED_IDENTIFIER_TAG, NestedRequireData, RequireReferencesState,
    inner_graph::state::InnerGraphState, is_same_function_const_access,
  },
  utils::eval::{self, BasicEvaluatedExpression},
  visitors::{
    ParsedJavaScriptAst, PatternIdentifier, ScanDependenciesResult,
    dependency::parser::location_advancer::DependencyLocationAdvancer,
    scope_info::{
      BindingState, ScopeInfoDB, ScopeInfoId, SymbolBinding, TagInfo, TagInfoId, VariableInfo,
      VariableInfoFlags,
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
      flags.sort_unstable();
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
pub type OptionalMembers = SmallVec<[bool; 2]>;
pub type MemberRanges = SmallVec<[Span; 2]>;
type RawMembers = SmallVec<[RawMember; 2]>;

/// Keep each segment together until its root needs member hooks. Spans and
/// owned names are only read when materializing the parallel hook arguments.
#[derive(Clone, Copy)]
struct RawMember {
  property: PropertyKeyData,
  object: Expr,
  optional: bool,
}

impl RawMember {
  fn atom(&self, parser: &JavascriptParser<'_>) -> Atom {
    let ast = parser.ast.ast;
    match self.property {
      PropertyKeyData::IdentifierName(identifier) => Atom::from(ast.get_utf8(identifier.name(ast))),
      PropertyKeyData::Expr(expr) => {
        if let Some(atom) = member_property_to_atom(ast, expr) {
          atom
        } else if let ExprData::IdentifierReference(ident) = ast.expr_data(expr)
          && let Some(atom) = parser.resolve_const_identifier_atom(ident)
        {
          atom
        } else {
          unreachable!("validated computed member property should convert to an atom")
        }
      }
    }
  }
}

struct RawExtractedMemberExpressionChainData {
  object: Expr,
  members: RawMembers,
}

/// Preserve extraction order (outermost first) for consumers that reverse it.
fn materialize_members(
  parser: &JavascriptParser<'_>,
  members: RawMembers,
) -> (AtomMembers, OptionalMembers, MemberRanges) {
  let ast = parser.ast.ast;
  let mut atoms = AtomMembers::with_capacity(members.len());
  let mut optionals = OptionalMembers::with_capacity(members.len());
  let mut ranges = MemberRanges::with_capacity(members.len());
  for member in members {
    atoms.push(member.atom(parser));
    optionals.push(member.optional);
    ranges.push(member.object.span(ast));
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
  pub name: String,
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

fn object_and_members_to_name(object: &str, members_reversed: &[impl AsRef<str>]) -> String {
  let total_len = object.len()
    + members_reversed.len()
    + members_reversed
      .iter()
      .map(|m| m.as_ref().len())
      .sum::<usize>();

  let mut name = String::with_capacity(total_len);
  name.push_str(object);
  let iter = members_reversed.iter();
  for member in iter.rev() {
    name.push('.');
    name.push_str(member.as_ref());
  }
  name
}

pub trait RootName {
  fn get_root_name<'ast>(&self, _ast: &'ast Ast<'_>) -> Option<&'ast str> {
    None
  }
}

impl RootName for Expr {
  fn get_root_name<'ast>(&self, ast: &'ast Ast<'_>) -> Option<&'ast str> {
    match ast.expr_data(*self) {
      ExprData::IdentifierReference(ident) => ident.get_root_name(ast),
      ExprData::ThisExpression(this) => this.get_root_name(ast),
      ExprData::MetaProperty(meta) => meta.get_root_name(ast),
      _ => None,
    }
  }
}

impl RootName for ThisExpression {
  fn get_root_name<'ast>(&self, _ast: &'ast Ast<'_>) -> Option<&'ast str> {
    Some("this")
  }
}

impl RootName for IdentifierReference {
  fn get_root_name<'ast>(&self, ast: &'ast Ast<'_>) -> Option<&'ast str> {
    Some(ast.get_utf8(self.name(ast)))
  }
}

impl RootName for MetaProperty {
  fn get_root_name<'ast>(&self, ast: &'ast Ast<'_>) -> Option<&'ast str> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeTerminated {
  Return,
  Throw,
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
}

impl StatementPath {
  fn span(&self) -> Span {
    self.span
  }
}

impl StatementPath {
  fn from_span(span: Span) -> Self {
    Self { span }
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
  blocks: Vec<Option<Box<AsyncDependenciesBlock>>>,
  block_parents: Vec<Option<usize>>,
  // ===== inputs =======
  pub(crate) source: &'parser str,
  pub ast: &'parser ParsedJavaScriptAst<'parser>,
  synthetic_asts: Vec<(&'parser ParsedJavaScriptAst<'parser>, usize)>,
  /// Active replacement AST index; `None` means the original module AST.
  pub(crate) active_synthetic_ast: Option<usize>,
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
  pub(crate) terminated: Option<ScopeTerminated>,
  pub(crate) in_short_hand: bool,
  pub(crate) in_assignment_pattern: bool,
  pub(crate) in_tagged_template_tag: bool,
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
  this_free_exports: walk_this::ThisFreeExports,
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
    let mut plugins: Vec<BoxJavascriptParserPlugin> = Vec::with_capacity(32 + parser_plugins.len());

    plugins.append(parser_plugins);

    plugins.push(Box::new(parser_plugin::InitializeEvaluating));
    plugins.push(Box::new(parser_plugin::JavascriptMetaInfoPlugin));
    plugins.push(Box::new(parser_plugin::ConstPlugin));
    plugins.push(Box::new(parser_plugin::UseStrictPlugin));

    if matches!(module_type, ModuleType::JsAuto | ModuleType::JsDynamic) {
      plugins.push(Box::new(
        parser_plugin::RequireContextDependencyParserPlugin,
      ));
      plugins.push(Box::new(
        parser_plugin::RequireEnsureDependenciesBlockParserPlugin,
      ));
    }
    plugins.push(Box::new(parser_plugin::CompatibilityPlugin));

    if module_type.is_js_auto() || module_type.is_js_esm() {
      let import_meta = javascript_options.import_meta();
      plugins.push(Box::<parser_plugin::ESMDetectionParserPlugin>::default());
      plugins.push(Box::new(
        parser_plugin::ImportMetaContextDependencyParserPlugin {
          webpack_context: import_meta
            .is_known_property_enabled(ImportMetaKnownProperties::WEBPACK_CONTEXT),
          glob: import_meta.is_known_property_enabled(ImportMetaKnownProperties::GLOB),
        },
      ));
      if import_meta.is_enabled() {
        plugins.push(Box::new(parser_plugin::ImportMetaPlugin));
      } else {
        plugins.push(Box::new(parser_plugin::ImportMetaDisabledPlugin));
      }

      plugins.push(Box::new(parser_plugin::ESMImportDependencyParserPlugin));
      plugins.push(Box::new(parser_plugin::ESMExportDependencyParserPlugin));
    }

    if compiler_options.amd.is_some() && (module_type.is_js_auto() || module_type.is_js_dynamic()) {
      plugins.push(Box::new(
        parser_plugin::AMDRequireDependenciesBlockParserPlugin,
      ));
      plugins.push(Box::new(parser_plugin::AMDDefineDependencyParserPlugin));
      plugins.push(Box::new(parser_plugin::AMDParserPlugin));
    }

    if module_type.is_js_auto() || module_type.is_js_dynamic() || module_type.is_js_esm() {
      plugins.push(Box::new(parser_plugin::CommonJsImportsParserPlugin));
    }

    if module_type.is_js_auto() || module_type.is_js_dynamic() {
      plugins.push(Box::new(parser_plugin::CommonJsPlugin));
      let commonjs_exports = javascript_options
        .commonjs
        .as_ref()
        .map_or(JavascriptParserCommonjsExportsOption::Enable, |commonjs| {
          commonjs.exports
        });
      if commonjs_exports != JavascriptParserCommonjsExportsOption::Disable {
        plugins.push(Box::new(parser_plugin::CommonJsExportsParserPlugin::new(
          commonjs_exports == JavascriptParserCommonjsExportsOption::SkipInEsm,
        )));
      }
    }

    // NodeStuffPlugin handles __dirname/__filename/global (CJS).
    let handle_cjs =
      (module_type.is_js_auto() || module_type.is_js_dynamic()) && compiler_options.node.is_some();
    if handle_cjs {
      plugins.push(Box::new(parser_plugin::NodeStuffPlugin::new(handle_cjs)));
    }

    if module_type.is_js_auto() || module_type.is_js_dynamic() || module_type.is_js_esm() {
      plugins.push(Box::new(parser_plugin::APIPlugin::new(
        compiler_options.output.module,
      )));
      plugins.push(Box::new(parser_plugin::ImportParserPlugin));
      plugins.push(Box::new(parser_plugin::WorkerPlugin::new(
        javascript_options
          .worker
          .as_ref()
          .expect("should have worker"),
      )));
      plugins.push(Box::new(parser_plugin::OverrideStrictPlugin));
    }

    let inline_exports = compiler_options.optimization.inline_exports;
    if inline_exports {
      build_info.inline_exports = true;
    }
    plugins.push(Box::new(parser_plugin::ConstValuePlugin::new(
      inline_exports,
    )));
    if compiler_options.optimization.inner_graph {
      plugins.push(Box::new(parser_plugin::InnerGraphParserPlugin::new(
        compiler_options.experiments.pure_functions,
      )));
    }

    if compiler_options.optimization.side_effects.is_true() {
      plugins.push(Box::new(parser_plugin::SideEffectsParserPlugin::new(
        compiler_options.experiments.pure_functions,
      )));
    }

    JavaScriptParserPluginDrive::new(plugins)
  }

  #[allow(clippy::too_many_arguments)]
  pub fn new(
    source: &'parser str,
    ast: &'parser ParsedJavaScriptAst<'parser>,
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
    // These three vectors are moved into the scan result and stay alive for the
    // whole build, so their capacity is a per-module constant cost. Most modules
    // have a handful of dependencies and no async blocks, while presentational
    // dependencies average around seven in a large app, so start small without
    // going all the way down to one element and let the rare large module grow.
    let dependencies = Vec::with_capacity(16);
    let blocks = Vec::with_capacity(4);
    let presentational_dependencies = Vec::with_capacity(8);
    let parser_exports_state: Option<bool> = None;
    let definitions_db = ScopeInfoDB::with_semantic(ast);
    let top_level_definitions = definitions_db.current_scope();

    Self {
      last_esm_import_order: 0,
      last_import_resource_identifier: None,
      ast,
      synthetic_asts: Vec::new(),
      active_synthetic_ast: None,
      javascript_options,
      source,
      errors,
      warning_diagnostics,
      dependencies,
      presentational_dependencies,
      blocks,
      in_try: false,
      terminated: None,
      in_short_hand: false,
      in_assignment_pattern: false,
      top_level_scope: TopLevelScope::Top,
      is_esm: matches!(module_type, ModuleType::JsEsm),
      in_tagged_template_tag: false,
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
      this_free_exports: Default::default(),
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
      for (index, (block, parent)) in self
        .blocks
        .into_iter()
        .zip(self.block_parents)
        .enumerate()
        .rev()
      {
        let mut block = block.expect("reserved parser block should be initialized");
        // Drain the indexed adjacency list without moving it out of its parent.
        #[allow(clippy::iter_with_drain)]
        for child in nested_blocks[index].drain(..).rev() {
          block.add_block(child);
        }
        if let Some(parent) = parent {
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

  pub fn collect_dependencies_for_block(
    &mut self,
    block_idx: usize,
    deps: Vec<BoxDependency>,
    f: impl FnOnce(&mut JavascriptParser),
  ) -> Vec<BoxDependency> {
    let old_deps = std::mem::replace(&mut self.dependencies, deps);
    let old_block_idx = self.collecting_dependencies_for_block.replace(block_idx);
    f(self);
    self.collecting_dependencies_for_block = old_block_idx;
    std::mem::replace(&mut self.dependencies, old_deps)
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
    let key = &self.ast.ast.source()[ident_span.start as usize..ident_span.end as usize];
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

  pub fn reserve_block(&mut self) -> usize {
    let index = self.blocks.len();
    self.blocks.push(None);
    self
      .block_parents
      .push(self.collecting_dependencies_for_block);
    index
  }

  pub fn set_block(&mut self, index: usize, mut block: Box<AsyncDependenciesBlock>) {
    if let Some(guard) = &self.current_branch_guard {
      for dep in block.dependencies_mut() {
        guard.bind_dependency(dep);
      }
    }
    debug_assert!(self.blocks[index].is_none());
    self.blocks[index] = Some(block);
  }

  pub fn add_block(&mut self, block: Box<AsyncDependenciesBlock>) {
    let index = self.reserve_block();
    self.set_block(index, block);
  }

  pub fn next_block_idx(&self) -> usize {
    self.blocks.len()
  }

  pub fn get_block_mut(&mut self, idx: usize) -> Option<&mut Box<AsyncDependenciesBlock>> {
    self.blocks.get_mut(idx).and_then(Option::as_mut)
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
    } else if curr_path.span().start == pos
      && let Some(prev) = &self.prev_statement
      && self.semicolons.contains(&prev.span().end)
    {
      true
    } else {
      false
    }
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

  pub(crate) fn get_tag_data_by_id<Data: TagInfoData>(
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
    let ExprData::IdentifierReference(identifier) = self.ast.ast.expr_data(root) else {
      return self.get_name_info_from_variable(root.get_root_name(self.ast.ast)?);
    };
    let resolution = self
      .definitions_db
      .semantic_context
      .identifier_resolution(self.ast, identifier);
    let Some(state) = self
      .definitions_db
      .resolve_identifier(self.ast, identifier, resolution)
    else {
      let ast = self.ast.ast;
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
    let ast = self.ast.ast;
    match ast.expr_data(object) {
      ExprData::CallExpression(expr) => {
        if !allowed_types.contains(AllowedMemberTypes::CallExpression) {
          return None;
        }
        let callee = expr.callee(ast);
        let (root, root_members) = if let Some(member) = callee.as_member_expression(ast) {
          let extracted = self.extract_member_expression_chain_raw(Expr::MemberExpression(member));
          (extracted.object, extracted.members)
        } else {
          (callee, RawMembers::new())
        };
        let root_info = {
          let NameInfo {
            name: resolved_root,
            info: root_info,
          } = self.get_name_info_from_root(root)?;
          root_info.map_or_else(
            || ExportedVariableInfo::Name(Atom::from(resolved_root)),
            |i| ExportedVariableInfo::VariableInfo(i.binding_state()),
          )
        };

        let root_members = root_members
          .iter()
          .rev()
          .map(|member| member.atom(self))
          .collect();
        let (mut members, mut members_optionals, mut member_ranges) =
          materialize_members(self, members);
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
        let root_info = {
          let NameInfo {
            name: resolved_root,
            info: root_info,
          } = self.get_name_info_from_root(object)?;
          root_info.map_or_else(
            || ExportedVariableInfo::Name(Atom::from(resolved_root)),
            |i| ExportedVariableInfo::VariableInfo(i.binding_state()),
          )
        };

        let (mut members, mut members_optionals, mut member_ranges) =
          materialize_members(self, members);
        let resolved_root = match &root_info {
          ExportedVariableInfo::Name(name) => name.as_str(),
          ExportedVariableInfo::VariableInfo(state) => self
            .definitions_db
            .expect_get_variable(*state)
            .name
            .expect("member expression root variable should have a name")
            .as_str(),
        };
        let name = object_and_members_to_name(resolved_root, &members);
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
    match self.ast.ast.expr_data(expr) {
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
    let (members, members_optionals, member_ranges) = materialize_members(self, members);
    ExtractedMemberExpressionChainData {
      object,
      members,
      members_optionals,
      member_ranges,
    }
  }

  fn has_const_member_target_root(&self, mut object: Expr) -> bool {
    if self.active_synthetic_ast.is_some() {
      return false;
    }
    let ast = self.ast.ast;
    let semantic = self.ast.semantic;
    loop {
      match ast.expr_data(object) {
        ExprData::MemberExpression(member) => {
          if member.optional(ast) {
            return false;
          }
          object = member.object(ast);
        }
        ExprData::ChainExpression(_) => return false,
        ExprData::IdentifierReference(ident) => {
          return semantic
            .reference_of(ident.node_id())
            .and_then(|r| semantic.reference(r).symbol)
            .and_then(|sym| self.definitions_db.symbol_metadata_state(sym))
            .is_some_and(|state| self.definitions_db.expect_get_variable(state).is_tagged());
        }
        ExprData::AwaitExpression(await_expr) => {
          return await_expr.argument(ast).is_import_expression(ast);
        }
        ExprData::CallExpression(call) => {
          let ExprData::IdentifierReference(callee) = ast.expr_data(call.callee(ast)) else {
            return false;
          };
          return match semantic
            .reference_of(callee.node_id())
            .and_then(|r| semantic.reference(r).symbol)
          {
            None => ast.get_utf8(callee.name(ast)) == "require",
            Some(sym) => self
              .definitions_db
              .symbol_metadata_state(sym)
              .and_then(|state| self.definitions_db.expect_get_variable(state).tag_info)
              .is_some_and(|tag_id| {
                self.definitions_db.expect_get_tag_info(tag_id).tag
                  == parser_plugin::CREATE_REQUIRE_SPECIFIER_TAG
              }),
          };
        }
        _ => return false,
      }
    }
  }

  pub(crate) fn resolve_const_identifier_atom(&self, ident: IdentifierReference) -> Option<Atom> {
    if self.active_synthetic_ast.is_some() {
      return None;
    }
    let ast = self.ast.ast;
    let semantic = self.ast.semantic;
    let ref_id = semantic.reference_of(ident.node_id())?;
    let reference = semantic.reference(ref_id);
    let symbol_id = reference.symbol?;
    let state = self.definitions_db.symbol_metadata_state(symbol_id)?;
    let data = self.get_variable_tag_data::<ConstValueData>(state, INLINABLE_CONST_TAG)?;
    if data.symbol != Some(symbol_id) {
      return None;
    }
    let evaluated = data.evaluated.as_ref()?;
    if !is_same_function_const_access(
      self,
      data.symbol,
      data.init_hi,
      ident.span(ast).real_lo(),
      reference.scope,
    ) {
      return None;
    }
    Some(match evaluated {
      EvaluatedInlinableValue::String(s) => s.clone(),
      EvaluatedInlinableValue::Number(n) => {
        Atom::from(rspack_util::ryu_js::Buffer::new().format(*n))
      }
      EvaluatedInlinableValue::Boolean(b) => Atom::from(if *b { "true" } else { "false" }),
      EvaluatedInlinableValue::Null => Atom::from("null"),
      EvaluatedInlinableValue::Undefined => Atom::from("undefined"),
    })
  }

  pub(crate) fn walk_computed_member_properties(&mut self, expr: Expr) {
    let ast = self.ast.ast;
    let mut object = expr;
    let mut props: SmallVec<[Expr; 2]> = SmallVec::new();
    loop {
      match ast.expr_data(object) {
        ExprData::MemberExpression(member) => {
          if member.computed(ast)
            && let PropertyKeyData::Expr(prop_expr) = ast.property_key_data(member.property(ast))
            && matches!(ast.expr_data(prop_expr), ExprData::IdentifierReference(_))
          {
            props.push(prop_expr);
          }
          object = member.object(ast);
        }
        ExprData::ChainExpression(chain) => {
          object = chain.expression(ast);
        }
        _ => break,
      }
    }
    for prop in props.into_iter().rev() {
      self.walk_expression(prop);
    }
  }

  fn extract_member_expression_chain_raw(
    &self,
    expr: Expr,
  ) -> RawExtractedMemberExpressionChainData {
    let ast = self.ast.ast;
    let mut object = expr;
    let mut members = RawMembers::new();
    let mut in_optional_chain = self.member_expr_in_optional_chain;
    loop {
      match ast.expr_data(object) {
        ExprData::MemberExpression(expr) => {
          let optional = in_optional_chain || expr.optional(ast);
          let property = expr.property(ast);
          let property_data = if expr.computed(ast) {
            let property_data = ast.property_key_data(property);
            if member_property_key_data_can_be_atom(ast, property_data) {
              property_data
            } else if !optional
              && let PropertyKeyData::Expr(prop_expr) = property_data
              && let ExprData::IdentifierReference(ident) = ast.expr_data(prop_expr)
              && self.has_const_member_target_root(expr.object(ast))
              && self.resolve_const_identifier_atom(ident).is_some()
            {
              property_data
            } else {
              break;
            }
          } else if let Some(identifier) = property.as_identifier_name(ast) {
            PropertyKeyData::IdentifierName(identifier)
          } else {
            break;
          };
          let member_object = expr.object(ast);
          members.push(RawMember {
            property: property_data,
            object: member_object,
            optional,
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
    let ast = self.ast.ast;
    let name = ast.get_utf8(ident.name(ast));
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
    let ast = self.ast.ast;
    for element in ast.optional_nodes(array_pat.elements(ast)).flatten() {
      self.enter_pattern(PatRef::Borrowed(element), on_ident);
    }
    if let Some(rest) = array_pat.rest(ast) {
      self.enter_rest_pattern(rest, on_ident);
    }
  }

  fn enter_assignment_pattern<F>(&mut self, assign: AssignmentPattern, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    self.enter_pattern(PatRef::Borrowed(assign.left(self.ast.ast)), on_ident);
  }

  fn enter_object_pattern<F>(&mut self, object: ObjectPattern, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    let ast = self.ast.ast;
    for property in ast.nodes(object.properties(ast)) {
      let value = property.value(ast);
      let old = self.in_short_hand;
      if property.shorthand(ast) {
        self.in_short_hand = true;
      }
      self.enter_pattern(PatRef::Borrowed(value), on_ident);
      self.in_short_hand = old;
    }
    if let Some(rest) = object.rest(ast) {
      self.enter_rest_pattern(rest, on_ident);
    }
  }

  fn enter_rest_pattern<F>(&mut self, rest: BindingRestElement, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    self.enter_pattern(PatRef::Borrowed(rest.argument(self.ast.ast)), on_ident)
  }

  pub(crate) fn enter_pattern<F>(&mut self, pattern: PatRef, on_ident: F)
  where
    F: FnOnce(&mut Self, BindingIdentifier, &str) + Copy,
  {
    match self.ast.ast.binding_pattern_data(pattern.as_pat()) {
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
    let ast = self.ast.ast;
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
    let ast = self.ast.ast;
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
        for declarator in ast.nodes(variable.declarators(ast)) {
          self.enter_pattern(PatRef::Borrowed(declarator.id(ast)), on_ident);
        }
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
    let ast = self.ast.ast;
    let drive = self.plugin_drive();
    let expr = if let Some(await_expr) = expr.as_await_expression(ast) {
      await_expr.argument(ast)
    } else {
      expr
    };
    let destructuring = if let Some(assign) = expr.as_assignment_expression(ast)
      && let Some(obj_pat) = assign.left(ast).as_object_assignment_target(ast)
    {
      self.enter_destructuring_assignment(obj_pat, assign.right(ast))
    } else {
      let can_collect = drive
        .can_collect_destructuring_assignment_properties(self, expr)
        .unwrap_or_default();
      can_collect.then_some(expr)
    };
    let destructuring_span = destructuring.map(|destructuring| destructuring.span(ast));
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
      let ast = self.ast.ast;
      let body = program.body(ast);
      if matches!(ast.source_type(), SourceType::Module) {
        self.set_strict(true);
        self.prev_statement = None;
        self.module_pre_walk_module_items(body);
      } else {
        self.detect_mode(program);
      }
      self.prev_statement = None;
      self.pre_walk_module_items(body);
      self.prev_statement = None;
      self.block_pre_walk_module_items(body);
      self.prev_statement = None;
      self.walk_module_items(body);
    }
    drive.finish(self);
  }

  fn set_strict(&mut self, value: bool) {
    let current_scope = self
      .definitions_db
      .expect_get_mut_scope(self.definitions_db.current_scope());
    current_scope.is_strict = value;
  }

  pub fn detect_mode(&mut self, program: Program) {
    // Semantic can rule out strict directives; module classification still follows Rspack.
    if self.is_strict()
      || !self
        .ast
        .semantic
        .scope(self.definitions_db.semantic_context.scope)
        .flags
        .strict
    {
      return;
    }
    let ast = self.ast.ast;
    for directive in ast.nodes(program.directives(ast)) {
      if ast.get_utf8(directive.value(ast)) == "use strict" {
        self.set_strict(true);
        return;
      }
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
}

impl<'parser> JavascriptParser<'parser> {
  pub fn evaluate_expression(&mut self, expr: Expr) -> BasicEvaluatedExpression<'parser> {
    let span = expr.span(self.ast.ast);
    match self.evaluating(expr) {
      Some(evaluated) => evaluated.with_expression_ast(Some(expr), self.active_synthetic_ast),
      None => BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi())
        .with_expression_ast(Some(expr), self.active_synthetic_ast),
    }
  }

  fn add_synthetic_ast(&mut self, ast: &'parser ParsedJavaScriptAst<'parser>) -> usize {
    let index = self.synthetic_asts.len();
    let semantic = self.definitions_db.register_ast(ast);
    self.synthetic_asts.push((ast, semantic));
    index
  }

  pub(crate) fn evaluate_expression_in_ast(
    &mut self,
    expression: Expr,
    ast: &'parser ParsedJavaScriptAst<'parser>,
  ) -> BasicEvaluatedExpression<'parser> {
    let ast = self.add_synthetic_ast(ast);
    let (synthetic_ast, semantic) = self.synthetic_asts[ast];
    let previous_ast = std::mem::replace(&mut self.ast, synthetic_ast);
    let previous_synthetic_ast = self.active_synthetic_ast.replace(ast);
    self.definitions_db.enter_ast(semantic);
    let evaluated = self.evaluate_expression(expression);
    self.definitions_db.leave_ast();
    self.active_synthetic_ast = previous_synthetic_ast;
    self.ast = previous_ast;
    evaluated
  }

  pub(crate) fn walk_expression_in_ast(&mut self, expression: Expr, ast: Option<usize>) {
    let Some(ast) = ast else {
      self.walk_expression(expression);
      return;
    };
    let (synthetic_ast, semantic) = self.synthetic_asts[ast];
    let previous_ast = std::mem::replace(&mut self.ast, synthetic_ast);
    let previous_synthetic_ast = self.active_synthetic_ast.replace(ast);
    self.definitions_db.enter_ast(semantic);
    self.walk_expression(expression);
    self.definitions_db.leave_ast();
    self.active_synthetic_ast = previous_synthetic_ast;
    self.ast = previous_ast;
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
    let ast = self.ast.ast;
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
        let resolution = self
          .definitions_db
          .semantic_context
          .identifier_resolution(self.ast, ident);
        let evaluate = |parser: &mut Self, name: &str| {
          drive.evaluate_identifier(parser, name, None, span.real_lo(), span.real_hi())
        };
        let result = if let Some(state) = self
          .definitions_db
          .resolve_identifier(self.ast, ident, resolution)
        {
          call_hooks_name::call_hooks_info(state, self, evaluate)
        } else if name == "undefined" {
          Some(eval::evaluate_to_undefined(span.real_lo(), span.real_hi()))
        } else {
          evaluate(self, name)
        };
        result.or_else(|| {
          // Hooks can change binding state, but not this AST's resolution.
          let state = self
            .definitions_db
            .resolve_identifier(self.ast, ident, resolution);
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
