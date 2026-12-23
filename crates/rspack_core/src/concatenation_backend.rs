use std::sync::Arc;

use arrayvec::ArrayString;
use fixedbitset::FixedBitSet;
use rayon::prelude::*;
use rspack_collections::{IdentifierIndexMap, IdentifierMap, SsoHashSet};
use rspack_error::{Error, Result};
use rspack_intern::{Atom, AtomSet};
use rspack_util::{
  SpanExt, concat_string,
  fx_hash::{FxHashMap, FxHashSet},
  itoa,
  swc::AstSubRangeExt,
};
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{
  Ast, BindingIdentifier, BindingPatternData, DeclData, ExportDefaultDeclarationKindData, ExprData,
  GetSpan, IdentifierName, IdentifierReference, LabelIdentifier, Lang, NodeId, NodeKindData,
  ScopeId, SourceType as SwcSourceType, Stmt, StmtData, Visit, VisitWith,
};
use swc_next_ecma_parser::{CommentMode, NoTokenParserConfig, Options as SwcParserOptions, Parser};
use swc_next_ecma_semantic::{AnalyzeOptions, Semantic, analyze};

use crate::{
  BuildMetaDefaultObject, BuildMetaExportsType, Compilation, ConcatenatedModuleAnalysis,
  ConcatenatedModuleIdent, ConcatenatedModuleInfo, ConcatenatedModuleReference,
  ConcatenatedModuleSymbol, Context, ExportInfo, ExportProvided, ExportsInfoArtifact, ExportsType,
  FindTargetResult, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier, ModuleInfo,
  ModuleStaticCache, RuntimeSpec, UsedName, escape_name_atom_ref, find_target,
  get_cached_readable_identifier, split_readable_identifier, utils::to_identifier_with_escaped,
};

/// Reusable read-only context shared by concatenation implementations.
pub struct ConcatenationContext<'a> {
  pub module_graph: &'a ModuleGraph,
  pub module_graph_cache: &'a ModuleGraphCacheArtifact,
  pub module_static_cache: &'a ModuleStaticCache,
  pub exports_info_artifact: &'a ExportsInfoArtifact,
  pub runtime: Option<&'a RuntimeSpec>,
  pub compiler_context: &'a Context,
  pub escaped_names: FxHashMap<Atom, Atom>,
  pub source_identifiers: FxHashMap<String, Vec<Atom>>,
  pub module_identifiers: IdentifierMap<Vec<Atom>>,
}

/// Allocates unique JavaScript identifiers while retaining per-base suffix cursors.
#[derive(Debug, Clone, Default)]
pub struct ConcatenationNameAllocator {
  used_names: AtomSet,
  suffix_counters: FxHashMap<Atom, u32>,
}

impl ConcatenationNameAllocator {
  pub fn new(used_names: FxHashSet<Atom>) -> Self {
    Self {
      used_names: used_names.into(),
      suffix_counters: FxHashMap::default(),
    }
  }

  pub fn contains(&self, name: &Atom) -> bool {
    self.used_names.contains(name)
  }

  pub fn insert(&mut self, name: Atom) {
    self.used_names.insert(name);
  }

  pub fn extend(&mut self, names: impl IntoIterator<Item = Atom>) {
    for name in names {
      self.insert(name);
    }
  }

  pub fn merge(&mut self, other: Self) {
    self.used_names.extend(other.used_names);
    for (base, next_suffix) in other.suffix_counters {
      self
        .suffix_counters
        .entry(base)
        .and_modify(|current| *current = (*current).max(next_suffix))
        .or_insert(next_suffix);
    }
  }

  /// Returns a unique name and reserves it in this allocator.
  pub fn find_new_name(&mut self, old_name: &str, extra_info: &[Atom]) -> Atom {
    let mut name = old_name;
    let mut inline;
    let mut owned;

    for info_part in extra_info {
      let prefix = info_part.as_str();
      let separator = if name.is_empty() || name.starts_with('_') || prefix.ends_with('_') {
        ""
      } else {
        "_"
      };
      // Keep the unescaped candidate for the next prefix in case of a collision.
      let mut candidate = ArrayString::<64>::new();
      if prefix.len() + separator.len() + name.len() <= candidate.capacity() {
        candidate.push_str(prefix);
        candidate.push_str(separator);
        candidate.push_str(name);
        inline = candidate;
        name = inline.as_str();
      } else {
        owned = concat_string!(prefix, separator, name);
        name = &owned;
      }

      let escaped = to_identifier_with_escaped(name);
      if !self.used_names.contains(escaped.as_ref()) {
        let candidate = Atom::from(escaped.as_ref());
        self.used_names.insert(candidate.clone());
        return candidate;
      }
    }

    let base_str = to_identifier_with_escaped(name);
    if !base_str.is_empty() && !self.used_names.contains(base_str.as_ref()) {
      let base = Atom::from(base_str.as_ref());
      self.used_names.insert(base.clone());
      return base;
    }

    let base = Atom::from(base_str.as_ref());
    let counter = self.suffix_counters.entry(base.clone()).or_insert(0);
    let mut i = *counter;
    let mut i_buffer = itoa::Buffer::new();

    let mut base_with_underscore = String::with_capacity(base.len() + 1);
    base_with_underscore.push_str(base.as_ref());
    base_with_underscore.push('_');

    let mut numbered = String::with_capacity(base_with_underscore.len() + 8);
    loop {
      numbered.clear();
      numbered.push_str(&base_with_underscore);
      numbered.push_str(i_buffer.format(i));

      if !self.used_names.contains(&numbered) {
        let candidate: Atom = Atom::from(numbered.as_str());
        self.used_names.insert(candidate.clone());
        *counter = i + 1;
        return candidate;
      }

      i += 1;
    }
  }
}

pub enum ConcatenationInterop {
  Namespace,
  Namespace2,
}

pub struct ConcatenationBindingPlan {
  pub info_id: ModuleIdentifier,
  pub export_name: Vec<Atom>,
  /// The defer flag on the re-export edge closest to the resolved target.
  pub reexport_deferred: Option<bool>,
  pub target: ConcatenationBindingTarget,
}

pub enum ConcatenationBindingTarget {
  InteropNamespace(ConcatenationInterop),
  InteropDefault,
  EsModule(Vec<Atom>),
  UnsupportedDefaultImport,
  Namespace,
  Circular,
  Direct {
    symbol: crate::ConcatenatedExport,
    used_name: Option<UsedName>,
  },
  Raw(crate::ConcatenatedExport),
  Inlined(UsedName),
  NamespaceExport(UsedName),
  Missing(Option<UsedName>),
  External(Option<UsedName>),
}

/// Stateful backend-independent binding resolver.
///
/// Shared read-only dependencies live in `context`, module binding state lives
/// in `module_to_info_map`, and only recursion-local cycle detection is created
/// per `resolve` call.
pub struct ConcatenationBindingResolver<'a> {
  pub context: &'a ConcatenationContext<'a>,
  pub module_to_info_map: &'a mut IdentifierIndexMap<ModuleInfo>,
  pub normalize_export_name: Option<fn(&ModuleGraph, &ModuleIdentifier, &mut Vec<Atom>)>,
}

impl<'a> ConcatenationBindingResolver<'a> {
  pub fn resolve(
    &self,
    info_id: &ModuleIdentifier,
    export_name: Vec<Atom>,
    strict_esm_module: bool,
  ) -> ConcatenationBindingPlan {
    self.resolve_inner(
      info_id,
      export_name,
      strict_esm_module,
      &mut Default::default(),
    )
  }

  fn resolve_inner(
    &self,
    info_id: &ModuleIdentifier,
    mut export_name: Vec<Atom>,
    strict_esm_module: bool,
    visited_exports: &mut SsoHashSet<ExportInfo>,
  ) -> ConcatenationBindingPlan {
    let module_graph = self.context.module_graph;
    let module_graph_cache = self.context.module_graph_cache;
    let exports_info_artifact = self.context.exports_info_artifact;
    let module_to_info_map = &*self.module_to_info_map;
    let runtime = self.context.runtime;
    let info = module_to_info_map
      .get(info_id)
      .expect("should have module info");
    let module = module_graph
      .module_by_identifier(&info.id())
      .expect("should have module");
    let exports_type = module.get_exports_type(
      module_graph,
      module_graph_cache,
      exports_info_artifact,
      strict_esm_module,
    );

    if let Some(normalize_export_name) = self.normalize_export_name {
      normalize_export_name(module_graph, info_id, &mut export_name);
    }

    if export_name.is_empty() {
      match exports_type {
        ExportsType::DefaultOnly => {
          return ConcatenationBindingPlan {
            info_id: *info_id,
            export_name,
            reexport_deferred: None,
            target: ConcatenationBindingTarget::InteropNamespace(ConcatenationInterop::Namespace2),
          };
        }
        ExportsType::DefaultWithNamed => {
          return ConcatenationBindingPlan {
            info_id: *info_id,
            export_name,
            reexport_deferred: None,
            target: ConcatenationBindingTarget::InteropNamespace(ConcatenationInterop::Namespace),
          };
        }
        _ => {}
      }
    } else {
      match exports_type {
        ExportsType::Namespace => {}
        ExportsType::DefaultWithNamed => match export_name.first().map(Atom::as_str) {
          Some("default") => export_name = export_name[1..].to_vec(),
          Some("__esModule") => {
            return ConcatenationBindingPlan {
              info_id: *info_id,
              export_name: export_name.clone(),
              reexport_deferred: None,
              target: ConcatenationBindingTarget::EsModule(export_name[1..].to_vec()),
            };
          }
          _ => {}
        },
        ExportsType::DefaultOnly => {
          if export_name.first().map(Atom::as_str) == Some("__esModule") {
            return ConcatenationBindingPlan {
              info_id: *info_id,
              export_name: export_name.clone(),
              reexport_deferred: None,
              target: ConcatenationBindingTarget::EsModule(export_name[1..].to_vec()),
            };
          }

          let first_export = export_name.remove(0);
          if first_export != "default" {
            return ConcatenationBindingPlan {
              info_id: *info_id,
              export_name,
              reexport_deferred: None,
              target: ConcatenationBindingTarget::UnsupportedDefaultImport,
            };
          }
        }
        ExportsType::Dynamic => match export_name.first().map(Atom::as_str) {
          Some("default") => {
            return ConcatenationBindingPlan {
              info_id: *info_id,
              export_name: export_name[1..].to_vec(),
              reexport_deferred: None,
              target: ConcatenationBindingTarget::InteropDefault,
            };
          }
          Some("__esModule") => {
            return ConcatenationBindingPlan {
              info_id: *info_id,
              export_name: export_name.clone(),
              reexport_deferred: None,
              target: ConcatenationBindingTarget::EsModule(export_name[1..].to_vec()),
            };
          }
          _ => {}
        },
      }
    }

    if export_name.is_empty() {
      return ConcatenationBindingPlan {
        info_id: info.id(),
        export_name,
        reexport_deferred: None,
        target: ConcatenationBindingTarget::Namespace,
      };
    }

    let exports_info = exports_info_artifact.get_exports_info_data(&info.id());
    let export_info = exports_info.get_export_info_without_mut_module_graph(&export_name[0]);
    let export_info_id = export_info.id();

    if !visited_exports.insert(export_info_id) {
      return ConcatenationBindingPlan {
        info_id: info.id(),
        export_name,
        reexport_deferred: None,
        target: ConcatenationBindingTarget::Circular,
      };
    }

    match info {
      ModuleInfo::Concatenated(info) => {
        if matches!(export_info.provided(), Some(ExportProvided::NotProvided)) {
          return ConcatenationBindingPlan {
            info_id: info.module,
            export_name,
            reexport_deferred: None,
            target: ConcatenationBindingTarget::Namespace,
          };
        }

        let export_id = export_name.first();
        let used_name = exports_info.get_used_name(exports_info_artifact, runtime, &export_name);

        if let Some(export_id) = export_id
          && let Some(direct_export) = info.export_map.as_ref().and_then(|map| map.get(export_id))
        {
          return ConcatenationBindingPlan {
            info_id: info.module,
            export_name,
            reexport_deferred: None,
            target: ConcatenationBindingTarget::Direct {
              symbol: direct_export.clone(),
              used_name,
            },
          };
        }

        if let Some(export_id) = export_id
          && let Some(raw_export) = info
            .raw_export_map
            .as_ref()
            .and_then(|map| map.get(export_id))
        {
          return ConcatenationBindingPlan {
            info_id: info.module,
            export_name,
            reexport_deferred: None,
            target: ConcatenationBindingTarget::Raw(raw_export.clone()),
          };
        }

        match find_target(
          &export_info,
          module_graph,
          exports_info_artifact,
          Arc::new(|module: &ModuleIdentifier| module_to_info_map.contains_key(module)),
          &mut Default::default(),
        ) {
          FindTargetResult::NoTarget => {}
          FindTargetResult::InvalidTarget(target) => {
            if let Some(mut export) = target.export {
              let target_exports_info = exports_info_artifact.get_exports_info_data(&target.module);
              export.extend_from_slice(&export_name[1..]);
              if let Some(used_name @ UsedName::Inlined(_)) =
                target_exports_info.get_used_name(exports_info_artifact, runtime, &export)
              {
                return ConcatenationBindingPlan {
                  info_id: info.module,
                  export_name,
                  reexport_deferred: None,
                  target: ConcatenationBindingTarget::Inlined(used_name),
                };
              }
            }
            panic!(
              "Target module of reexport is not part of the concatenation (export '{export_id:?}')"
            );
          }
          FindTargetResult::ValidTarget(reexport) => {
            if let Some(ref_info) = module_to_info_map.get(&reexport.module) {
              let target_export_name = if let Some(mut export) = reexport.export {
                export.extend(export_name.into_iter().skip(1));
                export
              } else {
                export_name.remove(0);
                export_name
              };
              let mut plan = self.resolve_inner(
                &ref_info.id(),
                target_export_name,
                module.build_meta().strict_esm_module(),
                visited_exports,
              );
              plan.reexport_deferred.get_or_insert(reexport.defer);
              return plan;
            }
          }
        }

        if info.namespace_export_symbol.is_some() {
          return ConcatenationBindingPlan {
            info_id: info.module,
            export_name,
            reexport_deferred: None,
            target: ConcatenationBindingTarget::NamespaceExport(
              used_name.expect("should have export name"),
            ),
          };
        }

        ConcatenationBindingPlan {
          info_id: info.module,
          export_name,
          reexport_deferred: None,
          target: ConcatenationBindingTarget::Missing(used_name),
        }
      }
      ModuleInfo::External(info) => {
        let used_name = exports_info.get_used_name(exports_info_artifact, runtime, &export_name);
        ConcatenationBindingPlan {
          info_id: info.module,
          export_name,
          reexport_deferred: None,
          target: ConcatenationBindingTarget::External(used_name),
        }
      }
    }
  }
}

impl ConcatenationNameAllocator {
  pub fn assign_module_binding_names(
    &mut self,
    module_info: &mut ConcatenatedModuleInfo,
    context: &ConcatenationContext,
  ) {
    let escaped_identifier = context.module_identifier(&module_info.module);
    let Some(analysis) = &module_info.analysis else {
      return;
    };
    for symbol in analysis.binding_to_ref.values() {
      let name = &symbol.name;
      let internal_name = if self.contains(name) {
        self.find_new_name(
          context
            .escaped_names
            .get(name)
            .expect("should have escaped name")
            .as_ref(),
          escaped_identifier,
        )
      } else {
        self.insert(name.clone());
        name.clone()
      };
      module_info
        .internal_names
        .insert(name.clone(), internal_name);
    }
  }

  pub fn assign_import_binding_name(
    &mut self,
    imported_name: &Atom,
    existing_name: Option<&Atom>,
    source: &str,
    module_info: &mut ConcatenatedModuleInfo,
    context: &ConcatenationContext,
  ) -> Atom {
    let can_use_name =
      !self.contains(imported_name) && crate::SAFE_IDENTIFIER.is_match(imported_name);
    let internal_name = existing_name.cloned().unwrap_or_else(|| {
      if can_use_name {
        self.insert(imported_name.clone());
        return imported_name.clone();
      }

      if imported_name == "default" {
        self.find_new_name("", context.source_identifier(source))
      } else {
        self.find_new_name(
          context
            .escaped_names
            .get(imported_name)
            .expect("should have escaped name")
            .as_ref(),
          context.module_identifier(&module_info.module),
        )
      }
    });

    if (existing_name.is_some() || !can_use_name)
      && let Some(raw_export_map) = module_info.raw_export_map.as_mut()
      && let Some(crate::ConcatenatedExport::Binding(symbol)) =
        raw_export_map.get_mut(imported_name)
    {
      *symbol = internal_name.clone();
    }
    module_info
      .internal_names
      .insert(imported_name.clone(), internal_name.clone());
    internal_name
  }

  pub fn assign_interop_names(
    &mut self,
    module_info: &mut ModuleInfo,
    context: &ConcatenationContext,
  ) {
    let module = module_info.id();
    let build_meta = context
      .module_graph
      .module_by_identifier(&module)
      .expect("should have module")
      .build_meta();
    let exports_type: BuildMetaExportsType = build_meta.exports_type();
    let default_object: BuildMetaDefaultObject = build_meta.default_object();
    let module_identifier = context.module_identifier(&module);
    if exports_type != BuildMetaExportsType::Namespace {
      module_info.set_interop_namespace_object_name(Some(
        self.find_new_name("namespaceObject", module_identifier),
      ));
    }

    if exports_type == BuildMetaExportsType::Default
      && !matches!(default_object, BuildMetaDefaultObject::Redirect)
    {
      module_info.set_interop_namespace_object2_name(Some(
        self.find_new_name("namespaceObject2", module_identifier),
      ));
    }

    if matches!(
      exports_type,
      BuildMetaExportsType::Dynamic | BuildMetaExportsType::Unset
    ) {
      module_info
        .set_interop_default_access_name(Some(self.find_new_name("default", module_identifier)));
    }
  }
}

/// Analyze generated JavaScript, which may be a script or a module.
pub fn analyze_program_identifiers(
  source: &str,
  jsx: bool,
) -> Result<Arc<ConcatenatedModuleAnalysis>> {
  analyze_identifiers(source, jsx, SwcSourceType::Unambiguous, |ast, semantic| {
    Arc::new(collect_ident(ast, semantic))
  })
}

/// Collect only unresolved names when no binding renaming or source positions are needed.
pub fn analyze_program_unresolved_names(source: &str, jsx: bool) -> Result<FxHashSet<Atom>> {
  analyze_identifiers(source, jsx, SwcSourceType::Unambiguous, |ast, semantic| {
    semantic
      .iter_references()
      .filter(|entry| entry.reference.symbol.is_none())
      .map(|entry| Atom::from(ast.get_utf8(entry.reference.name)))
      .collect()
  })
}

fn analyze_identifiers<T>(
  source: &str,
  jsx: bool,
  source_type: SwcSourceType,
  analyze_program: impl FnOnce(&Ast<'_>, &Semantic<'_>) -> T,
) -> Result<T> {
  let allocator = Allocator::new();
  let parse_return = Parser::init(
    &allocator,
    source,
    SwcParserOptions {
      source_type,
      lang: if jsx { Lang::Jsx } else { Lang::Js },
      preserve_parens: true,
      comments: CommentMode::None,
      decode_jsx_html_entities: false,
    },
    NoTokenParserConfig,
  )
  .parse();
  if let Some(diagnostic) = parse_return.diagnostics.into_iter().next() {
    return Err(Error::from_string(
      Some(source.to_string()),
      diagnostic.span.start as usize,
      diagnostic.span.end as usize,
      "JavaScript parse error:\n".to_string(),
      diagnostic.message.into_owned(),
    ));
  }

  let (ast, semantic) = analyze(parse_return.ast, AnalyzeOptions::default())
    .semantic
    .into_parts();
  // SAFETY: Analysis only reads handles from this AST, which is never mutated.
  Ok(analyze_program(unsafe { ast.ast() }, &semantic))
}

/// Copy only the facts needed after the arena-backed AST and semantic are dropped.
/// Binding identity, linked names, declarations and uses all come from semantic;
/// the node scan only records syntax needed to preserve shorthand property keys.
fn collect_ident(ast: &Ast<'_>, semantic: &Semantic<'_>) -> ConcatenatedModuleAnalysis {
  let mut shorthand = SsoHashSet::default();
  for index in 0..ast.node_count() {
    let node = NodeId::from_raw_unchecked(index as u32);
    match ast.kind_data(node) {
      NodeKindData::BindingProperty(property) if property.shorthand(ast) => {
        let value = property.value(ast);
        let value = value
          .as_assignment_pattern(ast)
          .map_or(value, |assignment| assignment.left(ast));
        shorthand.insert(value.node_id());
      }
      NodeKindData::ObjectProperty(property) if property.shorthand(ast) => {
        shorthand.insert(property.value(ast).node_id());
      }
      _ => {}
    }
  }
  let has_shorthand = !shorthand.is_empty();
  let mut analysis = ConcatenatedModuleAnalysis::default();
  let mut collected = FixedBitSet::with_capacity(semantic.iter_symbols().count());
  // Reuse storage across top-level rename groups, including declarations shared by linked symbols.
  let mut nodes = Vec::new();
  let mut non_top_level_seen = SsoHashSet::default();
  let top_level_scope = ScopeId::program(ast.source_type());
  for entry in semantic.iter_symbols() {
    if collected.contains(entry.id.index()) {
      continue;
    }
    let mut top_level = false;
    for symbol in semantic.linked_symbols(entry.id) {
      collected.insert(symbol.index());
      top_level |= semantic.scope_of_symbol(symbol) == top_level_scope;
    }
    let name_str = ast
      .get_wtf8(entry.symbol.name)
      .as_str()
      .expect("JavaScript identifier is UTF-8");
    // Only top-level symbols are ever renamed during scope hoisting; non-top-level
    // symbols only contribute their name to collision avoidance.
    if !top_level {
      if non_top_level_seen.insert(name_str) {
        analysis.non_top_level_names.push(Atom::from(name_str));
      }
      continue;
    }
    let name = Atom::from(name_str);
    nodes.clear();
    for symbol in semantic.linked_symbols(entry.id) {
      nodes.extend(
        semantic
          .declarations(symbol)
          .map(|declaration| declaration.node),
      );
      nodes.extend(
        semantic
          .uses(symbol)
          .iter()
          .map(|&reference| semantic.reference(reference).node),
      );
    }
    nodes.sort_unstable_by_key(|&node| (ast.span(node).start, node));
    nodes.dedup();
    let start = analysis.references.len();
    analysis
      .references
      .extend(nodes.iter().map(|&node| ConcatenatedModuleReference {
        span: ast.span(node),
        shorthand: has_shorthand && shorthand.contains(&node),
      }));
    let references = start..analysis.references.len();
    analysis
      .binding_to_ref
      .insert(entry.id, ConcatenatedModuleSymbol { name, references });
  }
  // SymbolId breaks ties in original insertion order without allocating cached sort keys.
  let references = &analysis.references;
  analysis.binding_to_ref.sort_unstable_by_key(|&id, symbol| {
    (
      references[symbol.references.clone()]
        .first()
        .map(|ident| ident.span.start),
      id,
    )
  });
  for entry in semantic.iter_references() {
    if entry.reference.symbol.is_none() {
      analysis.global_scope_ident.push(ConcatenatedModuleIdent {
        name: Atom::from(ast.get_utf8(entry.reference.name)),
        span: ast.span(entry.reference.node),
        shorthand: has_shorthand && shorthand.contains(&entry.reference.node),
      });
    }
  }
  analysis
}

fn statement_needs_semicolon(ast: &Ast<'_>, stmt: Stmt) -> bool {
  // An unbraced control-flow body can also continue into the next module.
  match ast.stmt_data(stmt) {
    StmtData::BlockStatement(_)
    | StmtData::EmptyStatement(_)
    | StmtData::SwitchStatement(_)
    | StmtData::TryStatement(_) => false,
    StmtData::Declaration(decl) => matches!(ast.decl_data(decl), DeclData::VariableDeclaration(_)),
    StmtData::IfStatement(stmt) => statement_needs_semicolon(
      ast,
      stmt.alternate(ast).unwrap_or_else(|| stmt.consequent(ast)),
    ),
    StmtData::LabeledStatement(stmt) => statement_needs_semicolon(ast, stmt.body(ast)),
    StmtData::WithStatement(stmt) => statement_needs_semicolon(ast, stmt.body(ast)),
    StmtData::WhileStatement(stmt) => statement_needs_semicolon(ast, stmt.body(ast)),
    StmtData::ForStatement(stmt) => statement_needs_semicolon(ast, stmt.body(ast)),
    StmtData::ForInStatement(stmt) => statement_needs_semicolon(ast, stmt.body(ast)),
    StmtData::ForOfStatement(stmt) => statement_needs_semicolon(ast, stmt.body(ast)),
    _ => true,
  }
}

/// Position of a missing final statement semicolon, before any trailing comments.
fn trailing_semicolon_position(ast: &Ast<'_>, source: &str) -> Option<u32> {
  let program = ast.root_program();
  let body = program.body(ast);
  if body.is_empty() {
    return None;
  }
  let item = body.get_node(ast, body.len() - 1)?;
  let needs_semicolon = match ast.stmt_data(item) {
    StmtData::ImportDeclaration(_)
    | StmtData::ExportAllDeclaration(_)
    | StmtData::TsExportAssignment(_)
    | StmtData::TsNamespaceExportDeclaration(_) => false,
    StmtData::ExportDefaultDeclaration(decl) => matches!(
      ast.export_default_declaration_kind_data(decl.declaration(ast)),
      ExportDefaultDeclarationKindData::Expr(_)
    ),
    StmtData::ExportNamedDeclaration(decl) => decl
      .declaration(ast)
      .is_some_and(|decl| matches!(ast.decl_data(decl), DeclData::VariableDeclaration(_))),
    _ => statement_needs_semicolon(ast, item),
  };
  let end = item.span(ast).real_hi();
  (needs_semicolon && source.as_bytes()[end as usize - 1] != b';').then_some(end)
}

/// Only allow declarations whose initialization cannot execute user code or
/// read an uninitialized binding. Function bodies are not evaluated here.
fn has_infallible_initialization(ast: &Ast<'_>) -> bool {
  ast
    .nodes(ast.root_program().body(ast))
    .all(|stmt| match ast.stmt_data(stmt) {
      StmtData::EmptyStatement(_) => true,
      StmtData::Declaration(decl) => match ast.decl_data(decl) {
        DeclData::Function(_) => true,
        DeclData::VariableDeclaration(var) => ast.nodes(var.declarators(ast)).all(|declarator| {
          matches!(
            ast.binding_pattern_data(declarator.id(ast)),
            BindingPatternData::BindingIdentifier(_)
          ) && declarator.init(ast).is_none_or(|init| {
            matches!(
              ast.expr_data(init),
              ExprData::Function(_)
                | ExprData::ArrowFunctionExpression(_)
                | ExprData::StringLiteral(_)
                | ExprData::NumericLiteral(_)
                | ExprData::BigIntLiteral(_)
                | ExprData::BooleanLiteral(_)
                | ExprData::NullLiteral(_)
            )
          })
        }),
        _ => false,
      },
      _ => false,
    })
}

pub fn analyze_module_scope(
  source: &str,
  jsx: bool,
  module_info: &mut ConcatenatedModuleInfo,
) -> Result<()> {
  analyze_identifiers(source, jsx, SwcSourceType::Module, |ast, semantic| {
    module_info.trailing_semicolon_position = trailing_semicolon_position(ast, source);
    module_info.infallible_initialization = has_infallible_initialization(ast);
    let analysis = collect_ident(ast, semantic);
    module_info.all_used_names = analysis
      .non_top_level_names()
      .iter()
      .cloned()
      .chain(
        analysis
          .unresolved_references()
          .map(|reference| reference.name.clone()),
      )
      .collect();
    module_info.analysis = Some(Arc::new(analysis));
    module_info.has_ast = true;
  })
}

/// Whether the program's decoded names mention an identifier with the given
/// prefix. References, bindings, property names and labels are all inspected so
/// escaped identifier forms are covered as well.
pub fn program_has_ident_with_prefix(ast: &Ast<'_>, prefix: &str) -> bool {
  struct PrefixFinder<'a> {
    ast: &'a Ast<'a>,
    prefix: &'a str,
    found: bool,
  }

  impl<'a> Visit<'a> for PrefixFinder<'a> {
    fn ast(&self) -> &Ast<'a> {
      self.ast
    }

    fn visit_identifier_reference(&mut self, node: IdentifierReference) {
      self.found |= self
        .ast
        .get_utf8(node.name(self.ast))
        .starts_with(self.prefix);
    }

    fn visit_binding_identifier(&mut self, node: BindingIdentifier) {
      self.found |= self
        .ast
        .get_utf8(node.name(self.ast))
        .starts_with(self.prefix);
    }

    fn visit_identifier_name(&mut self, node: IdentifierName) {
      self.found |= self
        .ast
        .get_utf8(node.name(self.ast))
        .starts_with(self.prefix);
    }

    fn visit_label_identifier(&mut self, node: LabelIdentifier) {
      self.found |= self
        .ast
        .get_utf8(node.name(self.ast))
        .starts_with(self.prefix);
    }
  }

  let mut finder = PrefixFinder {
    ast,
    prefix,
    found: false,
  };
  ast.root_program().visit_with(&mut finder);
  finder.found
}

impl<'a> ConcatenationContext<'a> {
  pub fn prepare(
    module_to_info_map: &IdentifierIndexMap<ModuleInfo>,
    compilation: &'a Compilation,
    runtime: Option<&'a RuntimeSpec>,
  ) -> ConcatenationContext<'a> {
    let module_graph = compilation.get_module_graph();
    let module_graph_cache = &compilation.module_graph_cache_artifact;
    let module_static_cache = &compilation.module_static_cache;
    let exports_info_artifact = &compilation.exports_info_artifact;
    let compiler_context = &compilation.options.context;
    enum IdentifierKey {
      Module(ModuleIdentifier),
      Source(String),
    }
    let (escaped_name_entries, identifier_entries) = module_to_info_map
      .par_values()
      .map(|info| {
        let (name_capacity, identifier_capacity) = match info {
          ModuleInfo::Concatenated(info) => {
            let import_map = info.import_map.as_ref();
            let import_sources = import_map.map_or(0, |map| map.len());
            let imported_names = import_map.map_or(0, |map| {
              map
                .values()
                .map(|imported| {
                  imported.specifiers.len() + usize::from(imported.namespace.is_some())
                })
                .sum::<usize>()
            });
            (
              info
                .analysis
                .as_ref()
                .map_or(0, |analysis| analysis.binding_to_ref.len())
                + imported_names,
              1 + import_sources,
            )
          }
          ModuleInfo::External(_) => (0, 1),
        };
        let mut escaped_names =
          FxHashMap::with_capacity_and_hasher(name_capacity, Default::default());
        let mut identifiers = Vec::with_capacity(identifier_capacity);
        let readable_identifier = get_cached_readable_identifier(
          &info.id(),
          module_graph,
          module_static_cache,
          compiler_context,
        );
        let module_identifier = split_readable_identifier(&readable_identifier);
        identifiers.push((IdentifierKey::Module(info.id()), module_identifier));

        if let ModuleInfo::Concatenated(info) = info {
          if let Some(analysis) = &info.analysis {
            for symbol in analysis.binding_to_ref.values() {
              escaped_names
                .entry(symbol.name.clone())
                .or_insert_with(|| escape_name_atom_ref(&symbol.name));
            }
          }

          if let Some(import_map) = &info.import_map {
            for ((source, _), imported) in import_map {
              identifiers.push((
                IdentifierKey::Source(source.clone()),
                split_readable_identifier(source.as_str()),
              ));
              for atom in &imported.specifiers {
                escaped_names
                  .entry(atom.clone())
                  .or_insert_with(|| escape_name_atom_ref(atom));
              }
              if let Some(namespace) = &imported.namespace {
                escaped_names
                  .entry(namespace.clone())
                  .or_insert_with(|| escape_name_atom_ref(namespace));
              }
            }
          }
        }

        (escaped_names.into_iter().collect::<Vec<_>>(), identifiers)
      })
      .reduce(
        || (Vec::new(), Vec::new()),
        |mut left, mut right| {
          left.0.append(&mut right.0);
          left.1.append(&mut right.1);
          left
        },
      );

    let mut escaped_names =
      FxHashMap::with_capacity_and_hasher(escaped_name_entries.len(), Default::default());
    escaped_names.extend(escaped_name_entries);
    let mut source_identifiers = FxHashMap::with_capacity_and_hasher(
      identifier_entries.len() - module_to_info_map.len(),
      Default::default(),
    );
    let mut module_identifiers = IdentifierMap::default();
    module_identifiers.reserve(module_to_info_map.len());
    for (key, identifier) in identifier_entries {
      match key {
        IdentifierKey::Module(module) => {
          module_identifiers.insert(module, identifier);
        }
        IdentifierKey::Source(source) => {
          source_identifiers.insert(source, identifier);
        }
      }
    }

    Self {
      module_graph,
      module_graph_cache,
      module_static_cache,
      exports_info_artifact,
      runtime,
      compiler_context,
      escaped_names,
      source_identifiers,
      module_identifiers,
    }
  }

  pub fn readable_identifier(&self, module: &ModuleIdentifier) -> String {
    get_cached_readable_identifier(
      module,
      self.module_graph,
      self.module_static_cache,
      self.compiler_context,
    )
  }

  pub fn module_identifier(&self, module: &ModuleIdentifier) -> &[Atom] {
    self
      .module_identifiers
      .get(module)
      .expect("should have escaped identifier")
  }

  pub fn source_identifier(&self, source: &str) -> &[Atom] {
    self
      .source_identifiers
      .get(source)
      .expect("should have escaped identifier")
  }
}
