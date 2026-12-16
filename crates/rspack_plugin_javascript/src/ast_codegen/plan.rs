//! Module-local indices only. A symbol is identified by its declaring module
//! and lexical binding, never by a placeholder embedded in JavaScript text.
use std::sync::Arc;

use rspack_core::{
  Compilation, ConstDependency, DependenciesBlock, Dependency, DependencyType, Module,
  ModuleDependency, ModuleIdentifier, NormalModule, RuntimeCondition, RuntimeSpec,
};
use rspack_error::{Result, error};
use rspack_util::swc::AstSubRangeExt;
use rustc_hash::{FxHashMap as Map, FxHashSet as Set};
use swc_next_ecma_ast::*;
use swc_next_ecma_semantic::{Semantic, SymbolFlags};

use super::Input;
use crate::dependency::{
  ESMCompatibilityDependency, ESMExportExpressionDependency, ESMExportHeaderDependency,
  ESMImportSideEffectDependency, PureExpressionDependency,
};

const DEFAULT: &str = "*default*";
struct Reference {
  request: String,
  name: String,
}
enum Export {
  Local(String),
  Forward(Reference),
}
#[derive(Default)]
pub(super) struct Symbols {
  imports: Map<String, Reference>,
  exports: Map<String, Export>,
  bindings: Vec<(String, Vec<u32>)>,
  reserved: Vec<String>,
}

fn text(a: &Ast<'_>, literal: StringLiteral) -> Result<String> {
  a.get_wtf8(literal.value(a))
    .as_str()
    .map(str::to_owned)
    .ok_or_else(|| error!("astCodegen strict: non-UTF8 module name"))
}
fn export_name(a: &Ast<'_>, name: ModuleExportName) -> Result<String> {
  match a.module_export_name_data(name) {
    ModuleExportNameData::IdentifierName(id) => Ok(a.get_utf8(id.name(a)).to_owned()),
    ModuleExportNameData::StringLiteral(s) => text(a, s),
  }
}
impl Symbols {
  pub(super) fn collect(a: &Ast<'_>, sem: &Semantic<'_>) -> Result<Self> {
    let mut facts = Self::default();
    let program = a.root_program();
    if a.source_type() != SourceType::Module {
      return Err(error!("astCodegen strict: expected an ES module"));
    }
    if program.hashbang(a).is_some() {
      return Err(error!("astCodegen strict: hashbang"));
    }
    for comment in a.comments() {
      if let Some(value) = comment.text(a.source())
        && (value.starts_with('!')
          || value.contains("@lic")
          || value.contains("@preserve")
          || value.contains("@cc_on"))
      {
        return Err(error!(
          "astCodegen strict: license comments require the text path"
        ));
      }
    }
    for entry in sem.iter_symbols() {
      let symbol = entry.id;
      let name = a
        .get_wtf8(entry.symbol.name)
        .as_str()
        .ok_or_else(|| error!("astCodegen strict: unsupported identifier"))?
        .to_string();
      if sem.scope_of_symbol(symbol) == ScopeId::program(a.source_type()) {
        if entry.symbol.flags.contains(SymbolFlags::IMPORT)
          && sem
            .uses(symbol)
            .iter()
            .any(|&r| sem.reference(r).flags.is_write())
        {
          return Err(error!("astCodegen strict: write to import {name}"));
        }
        let nodes = sem
          .declarations(symbol)
          .map(|d| d.node.raw())
          .chain(
            sem
              .uses(symbol)
              .iter()
              .map(|&r| sem.reference(r).node.raw()),
          )
          .collect();
        facts.bindings.push((name, nodes));
      } else {
        facts.reserved.push(name)
      }
    }
    for e in sem.iter_references() {
      if e.reference.symbol.is_none() {
        let name = a.get_utf8(e.reference.name);
        if matches!(
          name,
          "eval" | "arguments" | "require" | "module" | "exports" | "__webpack_require__"
        ) {
          return Err(error!("astCodegen strict: unsupported free name {name}"));
        }
        facts.reserved.push(name.to_owned());
      }
    }
    for stmt in a.nodes(program.body(a)) {
      match a.stmt_data(stmt) {
        StmtData::ImportDeclaration(d) => {
          if d.phase(a).is_some() || !d.attributes(a).is_empty() {
            return Err(error!("astCodegen strict: import attributes or phase"));
          }
          let request = text(a, d.source(a))?;
          for s in a.nodes(d.specifiers(a)) {
            let (local, name) = match a.import_declaration_specifier_data(s) {
              ImportDeclarationSpecifierData::ImportSpecifier(s) => {
                (s.local(a), export_name(a, s.imported(a))?)
              }
              ImportDeclarationSpecifierData::ImportDefaultSpecifier(s) => {
                (s.local(a), "default".into())
              }
              _ => return Err(error!("astCodegen strict: namespace import")),
            };
            facts.imports.insert(
              a.get_utf8(local.name(a)).into(),
              Reference {
                request: request.clone(),
                name,
              },
            );
          }
        }
        StmtData::ExportNamedDeclaration(d) => {
          if !d.attributes(a).is_empty() {
            return Err(error!("astCodegen strict: export attributes"));
          }
          if let Some(decl) = d.declaration(a) {
            let mut expose = |id: BindingIdentifier| {
              let n = a.get_utf8(id.name(a));
              facts.exports.insert(n.into(), Export::Local(n.into()));
            };
            match a.decl_data(decl) {
              DeclData::VariableDeclaration(v) => {
                for item in a.nodes(v.declarators(a)) {
                  expose(
                    item
                      .id(a)
                      .as_binding_identifier(a)
                      .ok_or_else(|| error!("astCodegen strict: destructuring export"))?,
                  );
                }
              }
              DeclData::Function(f) => expose(
                f.id(a)
                  .ok_or_else(|| error!("astCodegen strict: missing function name"))?,
              ),
              _ => {
                return Err(error!(
                  "astCodegen strict: unsupported exported declaration"
                ));
              }
            }
          }
          for spec in a.nodes(d.specifiers(a)) {
            let name = export_name(a, spec.local(a))?;
            let export = if let Some(src) = d.source(a) {
              Export::Forward(Reference {
                request: text(a, src)?,
                name,
              })
            } else {
              Export::Local(name)
            };
            facts
              .exports
              .insert(export_name(a, spec.exported(a))?, export);
          }
        }
        StmtData::ExportDefaultDeclaration(d) => {
          let local = match a.export_default_declaration_kind_data(d.declaration(a)) {
            ExportDefaultDeclarationKindData::Function(f) if f.id(a).is_some() => {
              a.get_utf8(f.id(a).expect("checked").name(a)).to_string()
            }
            ExportDefaultDeclarationKindData::Expr(_) => {
              facts.bindings.push((DEFAULT.into(), vec![]));
              DEFAULT.to_string()
            }
            _ => return Err(error!("astCodegen strict: unsupported default declaration")),
          };
          facts.exports.insert("default".into(), Export::Local(local));
        }
        StmtData::ExportAllDeclaration(_) => {
          return Err(error!("astCodegen strict: star re-export"));
        }
        _ => {}
      }
    }
    Ok(facts)
  }
}

#[derive(Default)]
pub(super) struct Names {
  pub nodes: Map<u32, Arc<str>>,
  pub default: Option<Arc<str>>,
}

pub(super) fn resolve(
  compilation: &Compilation,
  inputs: &[(ModuleIdentifier, &NormalModule, Input)],
) -> Result<Vec<Names>> {
  let mg = compilation.get_module_graph();
  let index: Map<_, _> = inputs
    .iter()
    .enumerate()
    .map(|(i, (id, _, _))| (*id, i))
    .collect();
  let mut taken: Set<String> = inputs
    .iter()
    .flat_map(|(_, _, i)| i.symbols.reserved.iter().cloned())
    .collect();
  let mut names = vec![];
  let mut edges = vec![];
  for (i, (id, module, input)) in inputs.iter().enumerate() {
    if !module.get_blocks().is_empty() {
      return Err(error!("astCodegen strict: dynamic blocks in {id}"));
    }
    let mut requests = Map::default();
    for dep in module.get_dependencies() {
      if let Some(import) = dep
        .as_ref()
        .as_any()
        .downcast_ref::<ESMImportSideEffectDependency>()
      {
        if let Some(target) = mg
          .get_resolved_module(import.id())
          .and_then(|id| index.get(id))
        {
          requests.insert(import.request(), *target);
        }
      } else if !matches!(
        dep.dependency_type(),
        DependencyType::EsmImportSpecifier
          | DependencyType::EsmExportSpecifier
          | DependencyType::EsmExportExpression
          | DependencyType::EsmExportHeader
          | DependencyType::EsmExportImportedSpecifier
      ) && !dep.as_ref().as_any().is::<PureExpressionDependency>()
      {
        return Err(error!(
          "astCodegen strict: unsupported dependency {:?} in {id}",
          dep.dependency_type()
        ));
      }
    }
    edges.push(requests);
    let mut locals = Map::default();
    for (local, _) in &input.symbols.bindings {
      if input.symbols.imports.contains_key(local) {
        continue;
      }
      let base = if local == DEFAULT {
        "__default_export"
      } else {
        local.as_str()
      };
      let mut candidate = base.to_string();
      let mut k = 0;
      while !taken.insert(candidate.clone()) {
        candidate = format!("{base}__{i}_{k}");
        k += 1;
      }
      locals.insert(local.as_str(), Arc::<str>::from(candidate));
    }
    names.push(locals);
  }
  let resolve = |mut i: usize, initial: &str| -> Result<Arc<str>> {
    let mut name = initial;
    let mut visited = Set::default();
    loop {
      if let Some(local) = names[i].get(name) {
        return Ok(local.clone());
      }
      let mut reference = inputs[i]
        .2
        .symbols
        .imports
        .get(name)
        .ok_or_else(|| error!("astCodegen strict: missing binding {name}"))?;
      loop {
        i = *edges[i].get(reference.request.as_str()).ok_or_else(|| {
          error!(
            "astCodegen strict: import {} outside group",
            reference.request
          )
        })?;
        if !visited.insert((i, reference.name.as_str())) {
          return Err(error!(
            "astCodegen strict: cyclic re-export {}",
            reference.name
          ));
        }
        match inputs[i].2.symbols.exports.get(&reference.name) {
          Some(Export::Local(local)) => {
            name = local;
            break;
          }
          Some(Export::Forward(other)) => reference = other,
          None => {
            return Err(error!(
              "astCodegen strict: missing export {}",
              reference.name
            ));
          }
        }
      }
    }
  };
  inputs
    .iter()
    .enumerate()
    .map(|(i, (_, _, input))| {
      let mut result = Names::default();
      for (local, nodes) in &input.symbols.bindings {
        if local == DEFAULT {
          result.default = Some(resolve(i, local)?);
          continue;
        }
        let name = resolve(i, local)?;
        for &node in nodes {
          result.nodes.insert(node, name.clone());
        }
      }
      Ok(result)
    })
    .collect()
}

pub(super) enum Edit {
  Literal(serde_json::Value),
  Undefined,
  EmptyBlock,
}
pub(super) type AstEditPlan = Map<u32, Edit>;

pub(super) fn edits(
  compilation: &Compilation,
  module: &NormalModule,
  runtime: Option<&RuntimeSpec>,
  ast: &Ast<'_>,
) -> Result<AstEditPlan> {
  let mut ranges = Map::default();
  let mut headers = None;
  for dep in &module.build_result().presentational_dependencies {
    let item = dep.as_ref().as_any();
    if let Some(c) = item.downcast_ref::<ConstDependency>() {
      let value = c.content.trim();
      let edit = match value {
        "" | ";"
          if headers
            .get_or_insert_with(|| {
              ast
                .nodes(ast.root_program().body(ast))
                .filter_map(|stmt| {
                  let span = stmt.span(ast);
                  matches!(
                    ast.stmt_data(stmt),
                    StmtData::ImportDeclaration(_) | StmtData::ExportNamedDeclaration(_)
                  )
                  .then_some((span.start, span.end))
                })
                .collect::<Set<_>>()
            })
            .contains(&(c.range.start, c.range.end)) =>
        {
          continue;
        }
        "{}" => Edit::EmptyBlock,
        "undefined" | "void 0" => Edit::Undefined,
        _ => Edit::Literal(
          serde_json::from_str(value)
            .map_err(|_| error!("astCodegen strict: unsupported constant {value}"))?,
        ),
      };
      if ranges.insert((c.range.start, c.range.end), edit).is_some() {
        return Err(error!("astCodegen strict: overlapping constant edits"));
      }
    } else if !item.is::<ESMCompatibilityDependency>()
      && !item.is::<ESMExportHeaderDependency>()
      && !item.is::<ESMExportExpressionDependency>()
    {
      return Err(error!(
        "astCodegen strict: unhandled template {:?}",
        dep.dependency_template()
      ));
    }
  }
  for dep in module.get_dependencies() {
    if let Some(pure) = dep
      .as_ref()
      .as_any()
      .downcast_ref::<PureExpressionDependency>()
    {
      match pure.get_runtime_condition(compilation, runtime) {
        RuntimeCondition::Boolean(true) => {}
        RuntimeCondition::Boolean(false) => {
          ranges.insert(
            (pure.range.start, pure.range.end),
            Edit::Literal(serde_json::Value::Null),
          );
        }
        _ => return Err(error!("astCodegen strict: conditional pure expression")),
      }
    }
  }
  let mut plan = Map::default();
  if !ranges.is_empty() {
    for i in 0..ast.node_count() {
      let node = NodeId::from_raw_unchecked(i as u32);
      let span = ast.span(node);
      let key = (span.start, span.end);
      if let Some(edit) = ranges.get(&key) {
        let kind = ast.node_kind(node);
        if match edit {
          Edit::EmptyBlock => kind.is_stmt(),
          _ => kind.is_expr(),
        } {
          plan.insert(node.raw(), ranges.remove(&key).expect("matched range"));
        }
      }
    }
    if !ranges.is_empty() {
      return Err(error!("astCodegen strict: edit does not cover an AST node"));
    }
  }
  Ok(plan)
}
