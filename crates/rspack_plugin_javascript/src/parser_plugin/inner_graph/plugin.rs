use std::sync::Arc;

use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, Dependency, DependencyId, DependencyRange, UsedByExports,
  UsedByExportsDeferredPureCheck,
};
use rspack_intern::AtomRef;
use rspack_util::SpanExt;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use swc_next_ecma_ast::{
  AssignmentExpression, AssignmentOperator, BindingIdentifier, Class, ClassElement,
  ClassElementData, ExportDefaultDeclarationKindData, Expr, ExprData, GetSpan, NodeId,
  NodeKindData, Program, Span, Stmt, StmtData, ThisExpression, VariableDeclaration,
  VariableDeclarator, VariableKind,
};

use super::state::{
  InnerGraphMapSetValue, InnerGraphMapUsage, InnerGraphMapValue, InnerGraphState,
  InnerGraphUsageOperation, TopLevelSymbol,
};
use crate::{
  Atom,
  dependency::{
    ESMImportSpecifierDependency, ImportDependency, ImportEagerDependency,
    PureExpressionDependency, URLDependency,
  },
  parser_plugin::{DEFAULT_STAR_JS_WORD, JavascriptParserPlugin},
  side_effects_parser_plugin::{
    is_pure_class_for_inner_graph, is_pure_class_member_for_inner_graph,
    is_pure_expression_for_inner_graph, is_pure_function,
  },
  visitors::{
    ExportedVariableInfo, HookMemberExpression, JavascriptParser, TagInfoData,
    scope_info::VariableInfoFlags,
  },
};

fn class_member_is_static(parser: &JavascriptParser, member: ClassElement) -> bool {
  let ast = parser.ast.ast;
  match ast.class_element_data(member) {
    ClassElementData::MethodDefinition(method) => method.r#static(ast),
    ClassElementData::PropertyDefinition(property) => property.r#static(ast),
    ClassElementData::StaticBlock(_) => true,
    ClassElementData::TsMethodDefinition(method) => method.r#static(ast),
    ClassElementData::TsIndexSignature(_) => false,
  }
}

#[derive(Debug)]
pub struct InnerGraphParserPlugin {
  analyze_pure_annotation: bool,
}

pub static TOP_LEVEL_SYMBOL: &str = "inner graph top level symbol";

impl InnerGraphParserPlugin {
  pub fn new(analyze_pure_annotation: bool) -> Self {
    Self {
      analyze_pure_annotation,
    }
  }

  pub fn for_each_expression(parser: &mut JavascriptParser, for_name: &str) {
    if !parser.inner_graph.is_enabled() || for_name != TOP_LEVEL_SYMBOL {
      return;
    }

    if let Some(tag_info) = parser.current_tag_info {
      let tag_info = parser.definitions_db.expect_get_tag_info(tag_info);
      let symbol =
        *TopLevelSymbol::downcast_ref(tag_info.data.as_deref().expect("should have data"));
      let usage = parser.inner_graph.get_top_level_symbol();
      parser.inner_graph.add_usage(
        symbol,
        match usage {
          Some(atom) => InnerGraphMapUsage::TopLevel(atom),
          None => InnerGraphMapUsage::True,
        },
      )
    }
  }

  pub fn for_each_statement(parser: &mut JavascriptParser, node: NodeId) {
    if let Some(v) = parser
      .inner_graph
      .statement_with_top_level_symbol
      .get(parser.active_synthetic_ast, node)
    {
      parser.inner_graph.set_top_level_symbol(Some(*v));

      if let Some(pure_part) = parser
        .inner_graph
        .statement_pure_part
        .get(parser.active_synthetic_ast, node)
      {
        let pure_part: &Span = pure_part;
        let pure_part_start = pure_part.real_lo();
        let pure_part_end = pure_part.real_hi();
        let dep = PureExpressionDependency::new(
          DependencyRange::new(pure_part_start, pure_part_end),
          *parser.module_identifier,
        );
        let dep_idx = parser.next_dependency_idx();
        parser.add_dependency(BoxDependency::new(dep));
        Self::on_usage(parser, InnerGraphUsageOperation::PureExpression(dep_idx));
      }
    }
  }

  pub fn infer_dependency_usage(
    state: &mut InnerGraphState,
    deferred_pure_checks_by_symbol: &[Vec<UsedByExportsDeferredPureCheck>],
    ns_deps_by_symbol: &[Vec<DependencyId>],
  ) -> Vec<(InnerGraphUsageOperation, Arc<UsedByExports>)> {
    let mut non_terminal = state
      .symbols
      .iter()
      .enumerate()
      .filter_map(|(index, symbol)| symbol.graph.is_some().then_some(index))
      .collect::<Vec<_>>();
    let mut processed = vec![HashSet::default(); state.symbols.len()];
    // Reuse a drained source set as the next propagation buffer.
    let mut new_set = HashSet::default();

    while !non_terminal.is_empty() {
      non_terminal.retain(|&key| {
        // Using enum to manipulate original is pretty hard, so I use an extra variable to
        // flagging the new set has changed to boolean `true`
        // you could refer https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/optimize/InnerGraph.js#L150
        let mut set_is_true = false;
        let mut is_terminal = true;
        let already_processed = &mut processed[key];
        if matches!(state.symbols[key].graph, Some(InnerGraphMapValue::Set(_))) {
          let Some(InnerGraphMapValue::Set(mut names)) = state.symbols[key].graph.take() else {
            unreachable!("checked Set value before removing inner graph entry")
          };
          already_processed.extend(names.iter().cloned());
          for name in names.drain() {
            match name {
              InnerGraphMapSetValue::Str(v) => {
                new_set.insert(InnerGraphMapSetValue::Str(v));
              }
              InnerGraphMapSetValue::TopLevel(dep_symbol) => {
                if dep_symbol.index() == key {
                  continue;
                }
                if !deferred_pure_checks_by_symbol[dep_symbol.index()].is_empty()
                  || !ns_deps_by_symbol[dep_symbol.index()].is_empty()
                {
                  new_set.insert(InnerGraphMapSetValue::TopLevel(dep_symbol));
                }
                match state.symbols[dep_symbol.index()].graph.as_ref() {
                  Some(InnerGraphMapValue::True) => {
                    set_is_true = true;
                    break;
                  }
                  Some(InnerGraphMapValue::Set(item_value)) => {
                    for i in item_value {
                      if matches!(i, InnerGraphMapSetValue::TopLevel(value) if value.index() == key)
                      {
                        continue;
                      }
                      if already_processed.contains(i) {
                        continue;
                      }
                      new_set.insert(i.clone());
                      if matches!(i, InnerGraphMapSetValue::TopLevel(_)) {
                        is_terminal = false;
                      }
                    }
                  }
                  _ => {}
                }
              }
            }
          }
          if set_is_true {
            new_set.clear();
            state.symbols[key].graph = Some(InnerGraphMapValue::True);
          } else if new_set.is_empty() {
            state.symbols[key].graph = Some(InnerGraphMapValue::Nil);
          } else {
            state.symbols[key].graph = Some(InnerGraphMapValue::Set(std::mem::replace(
              &mut new_set,
              names,
            )));
          }
        }

        // We use `""` to represent global_key.
        if is_terminal && key == TopLevelSymbol::global().index() {
          let (global, symbols) = state.symbols.split_first_mut().expect("global symbol");
          if let Some(global_value) = &global.graph {
            for symbol in symbols {
              let Some(value) = symbol.graph.as_mut() else {
                continue;
              };
              if !matches!(value, InnerGraphMapValue::True) {
                if matches!(global_value, InnerGraphMapValue::True) {
                  *value = InnerGraphMapValue::True;
                } else {
                  let mut merged_set = match value {
                    InnerGraphMapValue::Set(set) => std::mem::take(set),
                    InnerGraphMapValue::True => unreachable!(),
                    InnerGraphMapValue::Nil => HashSet::default(),
                  };
                  if let InnerGraphMapValue::Set(global_set) = global_value {
                    merged_set.extend(global_set.iter().cloned());
                  }
                  *value = InnerGraphMapValue::Set(merged_set);
                }
              }
            }
          }
        }
        !is_terminal
      });
    }

    let mut finalized = vec![];
    for (index, symbol) in state.symbols.iter_mut().enumerate() {
      if symbol.usages.is_empty() {
        continue;
      }
      let mut deferred_pure_checks = deferred_pure_checks_by_symbol[index].clone();
      let mut ns_deps = ns_deps_by_symbol[index].clone();
      let usage = symbol.graph.as_ref();
      let used_by_exports = if let Some(usage) = usage {
        match usage {
          InnerGraphMapValue::Set(set) => {
            let mut finalized_set = HashSet::default();
            for item in set {
              match item {
                InnerGraphMapSetValue::TopLevel(dep_symbol) => {
                  deferred_pure_checks.extend(
                    deferred_pure_checks_by_symbol[dep_symbol.index()]
                      .iter()
                      .cloned(),
                  );
                  for &dep_id in &ns_deps_by_symbol[dep_symbol.index()] {
                    if !ns_deps.contains(&dep_id) {
                      ns_deps.push(dep_id);
                    }
                  }
                }
                InnerGraphMapSetValue::Str(export_name) => {
                  finalized_set.insert(export_name.clone());
                }
              }
            }
            if ns_deps.is_empty() {
              UsedByExports::set(finalized_set)
            } else {
              UsedByExports::ns_member(finalized_set, ns_deps)
            }
          }
          InnerGraphMapValue::True => UsedByExports::bool(true),
          InnerGraphMapValue::Nil => {
            if ns_deps.is_empty() {
              UsedByExports::bool(false)
            } else {
              UsedByExports::ns_member(HashSet::default(), ns_deps)
            }
          }
        }
      } else if ns_deps.is_empty() {
        UsedByExports::bool(false)
      } else {
        UsedByExports::ns_member(HashSet::default(), ns_deps)
      }
      .with_deferred_pure_checks(deferred_pure_checks);
      // One payload per top level symbol: several dependencies can refer to the same
      // symbol and used to each clone the heap allocated export set.
      let used_by_exports = Arc::new(used_by_exports);
      for cb in symbol.usages.drain(..) {
        finalized.push((cb, Arc::clone(&used_by_exports)));
      }
    }

    finalized
  }

  pub fn finalize_dependency_usage(
    state: &mut InnerGraphState,
    dependencies: &mut [BoxDependency],
    blocks: &mut [Option<Box<AsyncDependenciesBlock>>],
  ) {
    if !state.is_enabled() || state.symbols.iter().all(|symbol| symbol.usages.is_empty()) {
      return;
    }

    let mut deferred_pure_checks_by_symbol = vec![Vec::new(); state.symbols.len()];
    let mut ns_deps_by_symbol = vec![Vec::new(); state.symbols.len()];
    let has_depend_on_pure = state
      .symbols
      .iter()
      .any(|symbol_data| !symbol_data.depend_on_pure.is_empty());
    let has_ns_member_spans = state
      .symbols
      .iter()
      .any(|symbol_data| !symbol_data.ns_member_spans.is_empty());
    if has_depend_on_pure || has_ns_member_spans {
      let mut dep_by_span: HashMap<(u32, u32), (DependencyId, Atom)> = dependencies
        .iter()
        .filter_map(|dep| {
          let specifier_dep = dep.downcast_ref::<ESMImportSpecifierDependency>()?;
          let range = specifier_dep.range()?;
          Some((
            (range.start, range.end),
            (*dep.id(), specifier_dep.imported_name().clone()),
          ))
        })
        .collect();

      let mut always_used_symbols = Vec::new();

      if has_ns_member_spans {
        for (symbol, symbol_data) in state.symbols.iter().enumerate() {
          if symbol_data.ns_member_spans.is_empty() {
            continue;
          }
          let mut ns_deps = Vec::with_capacity(symbol_data.ns_member_spans.len());
          for span in &symbol_data.ns_member_spans {
            if let Some((dep_id, _)) = dep_by_span.get(&(span.real_lo(), span.real_hi())) {
              ns_deps.push(*dep_id);
            } else {
              always_used_symbols.push(symbol);
              ns_deps.clear();
              break;
            }
          }
          if !ns_deps.is_empty() {
            ns_deps_by_symbol[symbol] = ns_deps;
          }
        }
      }

      if has_depend_on_pure {
        for (symbol, symbol_data) in state.symbols.iter().enumerate() {
          // A single UsedByExports edge cannot safely describe a pure
          // expression whose purity depends on multiple imported callees. Keep
          // the expression conservative until the dependency model can encode
          // the combined condition.
          if symbol_data.depend_on_pure.len() > 1 {
            always_used_symbols.push(symbol);
            continue;
          }
          let mut deferred_pure_checks = Vec::new();
          for (_name, span) in &symbol_data.depend_on_pure {
            if let Some((dep_id, import_name)) =
              dep_by_span.remove(&(span.real_lo(), span.real_hi()))
            {
              deferred_pure_checks.push(UsedByExportsDeferredPureCheck {
                dep_id,
                atom: import_name,
              });
            } else {
              always_used_symbols.push(symbol);
              deferred_pure_checks.clear();
              break;
            }
          }

          if !deferred_pure_checks.is_empty() {
            deferred_pure_checks_by_symbol[symbol] = deferred_pure_checks;
          }
        }
      }

      for symbol in always_used_symbols {
        state.symbols[symbol].graph = Some(InnerGraphMapValue::True);
        deferred_pure_checks_by_symbol[symbol].clear();
        ns_deps_by_symbol[symbol].clear();
      }
    }

    let mut import_dependency_usage = HashMap::default();
    for (operation, used_by_exports) in
      Self::infer_dependency_usage(state, &deferred_pure_checks_by_symbol, &ns_deps_by_symbol)
    {
      match operation {
        InnerGraphUsageOperation::PureExpression(dep_idx) => {
          let Some(dep) = dependencies.get_mut(dep_idx) else {
            continue;
          };
          if let Some(dep) = dep.downcast_mut::<PureExpressionDependency>() {
            dep.set_used_by_exports(Some(used_by_exports));
          }
        }
        InnerGraphUsageOperation::ESMImportSpecifier(dep_idx) => {
          let Some(dep) = dependencies.get_mut(dep_idx) else {
            continue;
          };
          if let Some(dep) = dep.downcast_mut::<ESMImportSpecifierDependency>() {
            dep.set_used_by_exports(Some(used_by_exports));
          }
        }
        InnerGraphUsageOperation::URLDependency(dep_idx) => {
          let Some(dep) = dependencies.get_mut(dep_idx) else {
            continue;
          };
          if let Some(dep) = dep.downcast_mut::<URLDependency>() {
            dep.set_used_by_exports(Some(used_by_exports));
          }
        }
        InnerGraphUsageOperation::ImportDependency(dep_id) => {
          import_dependency_usage.insert(dep_id, used_by_exports);
        }
      }
    }

    if !import_dependency_usage.is_empty() {
      // Parser blocks are still flat here; nested blocks are assembled afterwards.
      for block in blocks.iter_mut().flatten() {
        for dependency in block.dependencies_mut() {
          if let Some(used_by_exports) = import_dependency_usage.remove(dependency.id()) {
            if let Some(dependency) = dependency.downcast_mut::<ImportDependency>() {
              dependency.set_used_by_exports(Some(used_by_exports));
            } else if let Some(dependency) = dependency.downcast_mut::<ImportEagerDependency>() {
              dependency.set_used_by_exports(Some(used_by_exports));
            } else {
              unreachable!("inner graph import dependency should be a dynamic import dependency");
            }
          }
        }
      }

      for dependency in dependencies {
        if let Some(used_by_exports) = import_dependency_usage.remove(dependency.id()) {
          if let Some(dependency) = dependency.downcast_mut::<ImportEagerDependency>() {
            dependency.set_used_by_exports(Some(used_by_exports));
          } else {
            unreachable!("top-level import dependency should be ImportEagerDependency");
          }
        }
      }
      assert!(
        import_dependency_usage.is_empty(),
        "inner graph import dependencies should exist in the module dependencies or an async dependencies block"
      );
    }
  }

  pub fn add_variable_usage(parser: &mut JavascriptParser, name: &Atom, usage: InnerGraphMapUsage) {
    let symbol = Self::tag_top_level_symbol(parser, name, None);

    parser.inner_graph.add_usage(symbol, usage);
  }

  pub fn on_usage(parser: &mut JavascriptParser, operation: InnerGraphUsageOperation) {
    if parser.inner_graph.is_enabled()
      && let Some(symbol) = parser.inner_graph.get_top_level_symbol()
    {
      parser.inner_graph.symbols[symbol.index()]
        .usages
        .push(operation);
      // Without a top-level symbol, the dependency is always used, which is equivalent to not
      // attaching UsedByExports (or attaching UsedByExports::Bool(true)).
    }
    // When inner graph is disabled, dependencies keep their default unconditional behavior.
  }

  /// Reuses semantic declaration identity; synthetic export names use the scoped name lookup.
  pub fn tag_top_level_symbol<'key>(
    parser: &mut crate::visitors::JavascriptParser,
    name: impl Into<AtomRef<'key>>,
    identifier: Option<BindingIdentifier>,
  ) -> TopLevelSymbol {
    let name = name.into();
    let resolution = if let Some(identifier) = identifier {
      parser
        .definitions_db
        .resolve_binding(parser.ast, identifier)
    } else {
      parser.definitions_db.resolve_with_symbol(name)
    };
    if let Some(existing) = resolution.0.and_then(|state| {
      parser
        .get_variable_tag_data::<TopLevelSymbol>(state, TOP_LEVEL_SYMBOL)
        .copied()
    }) {
      return existing;
    }

    let name = name.to_atom();
    let symbol = parser.inner_graph.new_top_level_symbol(name.clone());
    parser.tag_variable_resolved(
      name,
      TOP_LEVEL_SYMBOL,
      Some(TagInfoData::into_any(symbol)),
      VariableInfoFlags::NORMAL,
      resolution,
    );
    symbol
  }
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for InnerGraphParserPlugin {
  fn program(&self, parser: &mut crate::visitors::JavascriptParser, _ast: Program) -> Option<bool> {
    parser.inner_graph.enable();

    None
  }

  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    if !parser.inner_graph.is_enabled() {
      return None;
    }

    None
  }

  fn pre_statement(
    &self,
    parser: &mut crate::visitors::JavascriptParser,
    stmt: Stmt,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() {
      return None;
    }

    if parser.is_top_level_scope()
      && let NodeKindData::Function(fn_decl) = parser.ast.ast.kind_data(stmt.node_id())
    {
      let ast = parser.ast.ast;
      let identifier = fn_decl.id(ast);
      let name = identifier.map_or_else(
        || DEFAULT_STAR_JS_WORD.as_str(),
        |ident| ast.get_utf8(ident.name(ast)),
      );
      let fn_variable = Self::tag_top_level_symbol(parser, name, identifier);

      parser.inner_graph.statement_with_top_level_symbol.insert(
        parser.active_synthetic_ast,
        stmt.node_id(),
        fn_variable,
      );

      return Some(true);
    }

    None
  }

  fn block_pre_statement(
    &self,
    parser: &mut crate::visitors::JavascriptParser,
    stmt: Stmt,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }

    if let NodeKindData::Class(class_decl) = parser.ast.ast.kind_data(stmt.node_id()) {
      let mut ns_member_spans = Vec::new();
      if is_pure_class_for_inner_graph(
        parser,
        self.analyze_pure_annotation,
        class_decl,
        parser.ast.comments,
        None,
        &mut ns_member_spans,
      ) {
        let ast = parser.ast.ast;
        let identifier = class_decl.id(ast);
        let name = identifier.map_or_else(
          || DEFAULT_STAR_JS_WORD.as_str(),
          |ident| ast.get_utf8(ident.name(ast)),
        );
        let class_variable = Self::tag_top_level_symbol(parser, name, identifier);
        for span in ns_member_spans {
          class_variable.add_ns_member_span(&mut parser.inner_graph, span);
        }
        parser.inner_graph.class_with_top_level_symbol.insert(
          parser.active_synthetic_ast,
          class_decl.node_id(),
          class_variable,
        );
        return Some(true);
      }
    }

    None
  }

  fn block_pre_module_declaration(
    &self,
    parser: &mut crate::visitors::JavascriptParser,
    export_decl: Stmt,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }

    let ast = parser.ast.ast;
    if let StmtData::ExportDefaultDeclaration(export_default) = ast.stmt_data(export_decl) {
      let declaration = export_default.declaration(ast);

      if let ExportDefaultDeclarationKindData::Class(class) =
        ast.export_default_declaration_kind_data(declaration)
      {
        let mut ns_member_spans = Vec::new();
        if is_pure_class_for_inner_graph(
          parser,
          self.analyze_pure_annotation,
          class,
          parser.ast.comments,
          None,
          &mut ns_member_spans,
        ) {
          let variable = Self::tag_top_level_symbol(parser, &*DEFAULT_STAR_JS_WORD, None);
          for span in ns_member_spans {
            variable.add_ns_member_span(&mut parser.inner_graph, span);
          }
          parser.inner_graph.class_with_top_level_symbol.insert(
            parser.active_synthetic_ast,
            class.node_id(),
            variable,
          );
        }
      } else if let ExportDefaultDeclarationKindData::Function(function) =
        ast.export_default_declaration_kind_data(declaration)
        && is_pure_function(parser, function)
      {
        let variable = Self::tag_top_level_symbol(parser, &*DEFAULT_STAR_JS_WORD, None);
        parser.inner_graph.statement_with_top_level_symbol.insert(
          parser.active_synthetic_ast,
          export_decl.node_id(),
          variable,
        );
      }
      if let ExportDefaultDeclarationKindData::Expr(export_part) =
        ast.export_default_declaration_kind_data(declaration)
      {
        let mut callees = vec![];
        let mut ns_member_spans = vec![];
        if is_pure_expression_for_inner_graph(
          parser,
          self.analyze_pure_annotation,
          export_part,
          parser.ast.comments,
          Some(&mut callees),
          &mut ns_member_spans,
        ) {
          let variable = Self::tag_top_level_symbol(parser, &*DEFAULT_STAR_JS_WORD, None);
          for (name, span) in callees {
            variable.add_depend_on(&mut parser.inner_graph, name, span);
          }
          for span in ns_member_spans {
            variable.add_ns_member_span(&mut parser.inner_graph, span);
          }
          let export_node = export_decl.node_id();
          parser.inner_graph.statement_with_top_level_symbol.insert(
            parser.active_synthetic_ast,
            export_node,
            variable,
          );
          if !matches!(
            ast.expr_data(export_part),
            ExprData::Function(_)
              | ExprData::ArrowFunctionExpression(_)
              | ExprData::StringLiteral(_)
              | ExprData::NumericLiteral(_)
              | ExprData::BigIntLiteral(_)
              | ExprData::BooleanLiteral(_)
              | ExprData::NullLiteral(_)
              | ExprData::RegExpLiteral(_)
          ) {
            parser.inner_graph.statement_pure_part.insert(
              parser.active_synthetic_ast,
              export_node,
              export_part.span(ast),
            );
          }
        }
      }
    }

    None
  }

  fn pre_declarator(
    &self,
    parser: &mut crate::visitors::JavascriptParser,
    decl: VariableDeclarator,
    stmt: VariableDeclaration,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }

    let ast = parser.ast.ast;
    if matches!(
      stmt.kind(ast),
      VariableKind::Using | VariableKind::AwaitUsing
    ) {
      return None;
    }

    if let Some(identifier) = decl.id(ast).as_binding_identifier(ast)
      && let Some(init) = decl.init(ast)
    {
      let name = ast.get_utf8(identifier.name(ast));
      let mut callees = vec![];
      let mut ns_member_spans = vec![];

      if let Some(class) = init.as_class(ast)
        && is_pure_class_for_inner_graph(
          parser,
          self.analyze_pure_annotation,
          class,
          parser.ast.comments,
          None,
          &mut ns_member_spans,
        )
      {
        let v = Self::tag_top_level_symbol(parser, name, Some(identifier));
        for span in ns_member_spans {
          v.add_ns_member_span(&mut parser.inner_graph, span);
        }

        parser.inner_graph.class_with_top_level_symbol.insert(
          parser.active_synthetic_ast,
          class.node_id(),
          v,
        );
      } else if !init.is_class(ast)
        && is_pure_expression_for_inner_graph(
          parser,
          self.analyze_pure_annotation,
          init,
          parser.ast.comments,
          Some(&mut callees),
          &mut ns_member_spans,
        )
      {
        let v = Self::tag_top_level_symbol(parser, name, Some(identifier));
        for (symbol, span) in callees {
          v.add_depend_on(&mut parser.inner_graph, symbol, span);
        }
        for span in ns_member_spans {
          v.add_ns_member_span(&mut parser.inner_graph, span);
        }

        parser.inner_graph.decl_with_top_level_symbol.insert(
          parser.active_synthetic_ast,
          decl.node_id(),
          v,
        );
      }
    }

    None
  }

  fn statement(&self, parser: &mut crate::visitors::JavascriptParser, stmt: Stmt) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }

    parser.inner_graph.set_top_level_symbol(None);

    Self::for_each_statement(parser, stmt.node_id());

    None
  }

  fn module_declaration(&self, parser: &mut JavascriptParser<'p>, stmt: Stmt) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }

    parser.inner_graph.set_top_level_symbol(None);
    let ast = parser.ast.ast;
    let stmt_node = stmt.node_id();

    if let Some(v) = parser
      .inner_graph
      .statement_with_top_level_symbol
      .get(parser.active_synthetic_ast, stmt_node)
    {
      parser.inner_graph.set_top_level_symbol(Some(*v));

      if let Some(pure_part) = parser
        .inner_graph
        .statement_pure_part
        .get(parser.active_synthetic_ast, stmt_node)
      {
        let pure_part: &Span = pure_part;
        let pure_part_start = pure_part.real_lo();
        let pure_part_end = pure_part.real_hi();
        let dep = PureExpressionDependency::new(
          DependencyRange::new(pure_part_start, pure_part_end),
          *parser.module_identifier,
        );
        let dep_idx = parser.next_dependency_idx();
        parser.add_dependency(BoxDependency::new(dep));
        Self::on_usage(parser, InnerGraphUsageOperation::PureExpression(dep_idx));
      }
    }

    if let StmtData::ExportDefaultDeclaration(default_decl) = ast.stmt_data(stmt) {
      match ast.export_default_declaration_kind_data(default_decl.declaration(ast)) {
        ExportDefaultDeclarationKindData::Class(class) => {
          Self::for_each_statement(parser, class.node_id());
        }
        ExportDefaultDeclarationKindData::Function(function) => {
          Self::for_each_statement(parser, function.node_id());
        }
        _ => {}
      }
    }

    None
  }

  fn class_extends_expression(
    &self,
    parser: &mut JavascriptParser<'p>,
    super_class: Expr,
    class: Class,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }

    let mut ns_member_spans = Vec::new();
    let is_pure_super_class = is_pure_expression_for_inner_graph(
      parser,
      self.analyze_pure_annotation,
      super_class,
      parser.ast.comments,
      None,
      &mut ns_member_spans,
    );

    if let Some(v) = parser
      .inner_graph
      .class_with_top_level_symbol
      .get(parser.active_synthetic_ast, class.node_id())
      && is_pure_super_class
    {
      parser.inner_graph.set_top_level_symbol(Some(*v));

      let expr_span = super_class.span(parser.ast.ast);

      let dep = PureExpressionDependency::new(
        DependencyRange::new(expr_span.real_lo(), expr_span.real_hi()),
        *parser.module_identifier,
      );
      let dep_idx = parser.next_dependency_idx();
      parser.add_dependency(BoxDependency::new(dep));
      Self::on_usage(parser, InnerGraphUsageOperation::PureExpression(dep_idx));
    }

    None
  }

  fn class_body_element(
    &self,
    parser: &mut JavascriptParser<'p>,
    element: ClassElement,
    class: Class,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }
    if let Some(top_level_symbol) = parser
      .inner_graph
      .class_with_top_level_symbol
      .get(parser.active_synthetic_ast, class.node_id())
    {
      let top_level_symbol_variable_name = parser
        .inner_graph
        .top_level_symbol(top_level_symbol)
        .name
        .clone();
      parser.inner_graph.set_top_level_symbol(None);
      /*
       * ```js
       * var A = class B {
       *   static {
       *     this;
       *     B;
       *   }
       * }
       * ```
       * Alias `this` and `B` (class ident) to top level symbol `A` here, so `A` is used if `this` or `B`
       * is used in static block (`add_usage` in identifier hook and this hook), even `A` is not used in
       * any other place.
       */
      if matches!(
        parser.ast.ast.class_element_data(element),
        ClassElementData::StaticBlock(_)
      ) {
        let class_var = parser
          .get_variable_info(&top_level_symbol_variable_name)
          .map(|info| ExportedVariableInfo::VariableInfo(info.binding_state()))
          .unwrap_or(ExportedVariableInfo::Name(top_level_symbol_variable_name));
        if let Some(class_ident) = class.id(parser.ast.ast) {
          parser.set_variable(
            Atom::from(parser.ast.ast.get_utf8(class_ident.name(parser.ast.ast))),
            class_var.clone(),
          );
        }
        parser.set_variable("this".into(), class_var);
      }
    }

    None
  }

  fn class_body_value(
    &self,
    parser: &mut JavascriptParser<'p>,
    element: ClassElement,
    expr_span: Span,
    class: Class,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || !parser.is_top_level_scope() {
      return None;
    }
    let mut ns_member_spans = Vec::new();
    let pure_member = is_pure_class_member_for_inner_graph(
      parser,
      self.analyze_pure_annotation,
      element,
      parser.ast.comments,
      None,
      &mut ns_member_spans,
    );
    if let Some(v) = parser
      .inner_graph
      .class_with_top_level_symbol
      .get(parser.active_synthetic_ast, class.node_id())
    {
      if !class_member_is_static(parser, element) || pure_member {
        parser.inner_graph.set_top_level_symbol(Some(*v));
        if !matches!(
          parser.ast.ast.class_element_data(element),
          ClassElementData::MethodDefinition(_) | ClassElementData::TsMethodDefinition(_)
        ) && class_member_is_static(parser, element)
        {
          let dep = PureExpressionDependency::new(
            DependencyRange::new(expr_span.real_lo(), expr_span.real_hi()),
            *parser.module_identifier,
          );
          let dep_idx = parser.next_dependency_idx();
          parser.add_dependency(BoxDependency::new(dep));
          Self::on_usage(parser, InnerGraphUsageOperation::PureExpression(dep_idx));
        }
      } else {
        parser.inner_graph.set_top_level_symbol(None);
      }
    }

    None
  }

  fn declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    decl: VariableDeclarator,
    _stmt: VariableDeclaration,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() {
      return None;
    }

    if let Some(v) = parser
      .inner_graph
      .decl_with_top_level_symbol
      .get(parser.active_synthetic_ast, decl.node_id())
    {
      parser.inner_graph.set_top_level_symbol(Some(*v));

      let ast = parser.ast.ast;
      // Class initializers are tracked separately in class_with_top_level_symbol.
      let init = decl
        .init(ast)
        .expect("inner graph declarator has an initializer");
      if !matches!(
        ast.expr_data(init),
        ExprData::Function(_)
          | ExprData::ArrowFunctionExpression(_)
          | ExprData::StringLiteral(_)
          | ExprData::NumericLiteral(_)
          | ExprData::BigIntLiteral(_)
          | ExprData::BooleanLiteral(_)
          | ExprData::NullLiteral(_)
          | ExprData::RegExpLiteral(_)
      ) {
        let init_span = init.span(ast);
        let dep = PureExpressionDependency::new(
          DependencyRange::new(init_span.real_lo(), init_span.real_hi()),
          *parser.module_identifier,
        );
        let dep_idx = parser.next_dependency_idx();
        parser.add_dependency(BoxDependency::new(dep));
        Self::on_usage(parser, InnerGraphUsageOperation::PureExpression(dep_idx));
      }

      parser.walk_expression(init);
      parser.inner_graph.set_top_level_symbol(None);
      return Some(true);
    } else if decl
      .id(parser.ast.ast)
      .is_binding_identifier(parser.ast.ast)
      && let Some(init) = decl.init(parser.ast.ast)
      && init.is_class(parser.ast.ast)
      && parser
        .inner_graph
        .class_with_top_level_symbol
        .get(parser.active_synthetic_ast, init.node_id())
        .is_some()
    {
      parser.walk_expression(init);
      parser.inner_graph.set_top_level_symbol(None);
      return Some(true);
    }

    None
  }

  fn member(
    &self,
    parser: &mut JavascriptParser<'p>,
    _expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    Self::for_each_expression(parser, for_name);
    None
  }

  fn assign(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: AssignmentExpression,
    _span: Span,
    for_name: &str,
  ) -> Option<bool> {
    if !parser.inner_graph.is_enabled() || for_name != TOP_LEVEL_SYMBOL {
      return None;
    }
    if expr.operator(parser.ast.ast) == AssignmentOperator::Assign {
      return Some(true);
    }
    None
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    _span: Span,
    for_name: &str,
  ) -> Option<bool> {
    Self::for_each_expression(parser, for_name);
    None
  }

  fn this(
    &self,
    parser: &mut JavascriptParser<'p>,
    _expr: ThisExpression,
    for_name: &str,
  ) -> Option<bool> {
    Self::for_each_expression(parser, for_name);
    None
  }
}
