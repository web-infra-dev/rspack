use std::cell::RefCell;

use rspack_core::{
  CodeGenerationDataImportBindings, Compilation, ModuleIdentifier, NormalModule, RuntimeSpec,
  SourceType,
  rspack_sources::{
    MapOptions, Mapping, Source, SourceMap,
    stream_chunks::{TextSpan, get_generated_source_info},
    utf16_len,
  },
};
use rspack_plugin_javascript::Atom;
use rspack_util::{fx_hash::FxIndexSet, swc::AstSubRangeExt};
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{
  Ast, AstCtx, ImportDeclarationSpecifierData, ImportOrExportKind, Lang, ModuleExportNameData,
  ScopeId, SourceType as AstSourceType, StmtData,
};
use swc_next_ecma_parser::{NoTokenParserConfig, Options, Parser};
use swc_next_ecma_semantic::{
  AnalyzeOptions, Semantic, SymbolFlags, SyntaxChecks, analyze, scope::ScopeKind,
};

use crate::SourceReference;

type Position = (u32, u32);

struct SourceScopes {
  bindings: Vec<(String, Option<String>)>,
  end: Position,
  nested_scopes: Vec<(Position, Position)>,
  generated_nested_positions: FxHashSet<Position>,
}

enum SourceOwner {
  Unmapped,
  Module(usize, u32),
  Unavailable,
}

struct SourceEntry {
  owner: SourceOwner,
  scope_index: Option<usize>,
}

/// Add module scopes for the ESM imports rewritten during code generation.
pub(super) fn add_import_binding_scopes(
  compilation: &Compilation,
  runtime: &RuntimeSpec,
  map: &mut SourceMap,
  source: &dyn Source,
  references: &[SourceReference],
  modules: &mut dyn Iterator<Item = ModuleIdentifier>,
) {
  if map.scopes().is_some() || map.ranges().is_some() {
    return;
  }

  let module_graph = compilation.get_module_graph();
  let codegen = compilation.code_generation_results.inner();
  let mut entries: FxHashMap<&str, SourceEntry> = map
    .sources()
    .iter()
    .map(|source| {
      (
        source.as_str(),
        SourceEntry {
          owner: SourceOwner::Unmapped,
          scope_index: None,
        },
      )
    })
    .collect();
  let mut modules_with_bindings = Vec::new();
  let options = MapOptions::new(true);
  for identifier in modules {
    let Some(result) = codegen
      .get(&identifier)
      .and_then(|entry| entry.get(runtime))
    else {
      continue;
    };
    let Some(generated) = result.get(&SourceType::JavaScript) else {
      continue;
    };
    let Some(module_map) = generated.map(&options) else {
      continue;
    };
    // ConcatSource deduplicates these names across all modules. Inspect each
    // module map before that provenance is lost, including modules that have
    // no import metadata of their own.
    let bindings = result.data().get::<CodeGenerationDataImportBindings>();
    for (index, name) in module_map.sources().iter().enumerate() {
      if let Some(entry) = entries.get_mut(name.as_str()) {
        entry.owner = if matches!(entry.owner, SourceOwner::Unmapped) && bindings.is_some() {
          SourceOwner::Module(modules_with_bindings.len(), index as u32)
        } else {
          SourceOwner::Unavailable
        };
      }
    }
    if let Some(bindings) = bindings {
      modules_with_bindings.push((identifier, generated, module_map, bindings));
    }
  }

  let sources = references
    .iter()
    .enumerate()
    .map(|(index, reference)| {
      let name = map.get_source(index)?;
      let entry = entries.get_mut(name)?;
      let SourceOwner::Module(module_index, source_index) = entry.owner else {
        return None;
      };
      let (module, generated, module_map, bindings) = &modules_with_bindings[module_index];
      let owner = module_graph.module_by_identifier(module)?;
      let path = owner
        .downcast_ref::<NormalModule>()?
        .resource_resolved_data()
        .path()?
        .as_str();
      match reference {
        SourceReference::Module(reference) if reference == module => {}
        // Loader maps can name the authored resource instead of the module request.
        SourceReference::Source(reference) if reference.as_ref() == path => {}
        _ => return None,
      }
      let scopes = authored_scopes(
        Lang::from_path(path),
        map.get_source_content(index)?,
        &owner
          .build_result()
          .source
          .as_ref()?
          .source()
          .into_string_lossy(),
        bindings,
        generated.as_ref(),
        module_map,
        source_index,
      )?;
      entry.scope_index = Some(index);
      Some(scopes)
    })
    .collect::<Vec<_>>();
  if sources.iter().all(Option::is_none) {
    return;
  }

  let Some(generated_ranges) = collect_generated_ranges(source, &entries, &sources) else {
    return;
  };

  // Keep indices of existing mapping names unchanged, including duplicates.
  let mut added_names = FxIndexSet::<&str>::default();
  // Only append names for scopes; reusing a name already in mappings is optional.
  let mut definitions = vec![None; sources.len()];
  let mut scopes = vec![None; sources.len()];
  let mut counts = vec![0usize; sources.len()];
  for &(index, _, _) in &generated_ranges {
    counts[index] += 1;
  }
  for (index, count) in counts.into_iter().enumerate() {
    if count == 0 {
      continue;
    }
    let initial_names = added_names.len();
    let mut name_index = |name| (map.names().len() + added_names.insert_full(name).0) as u64;
    let source = sources[index]
      .as_ref()
      .expect("range has an original scope");

    // Original scope start with kind, at (0, 0). Each source has its own scope
    // and variable index state. Binding expressions use absolute 1-based indices.
    let mut scope = String::from("BCAA");
    encode_unsigned(&mut scope, name_index("Module") * 2);
    scope.push_str(",D");
    let mut previous_name = 0;
    let mut expressions = String::new();
    for (name, expression) in &source.bindings {
      let name = name_index(name.as_str());
      encode_delta(&mut scope, name, previous_name);
      previous_name = name;
      encode_unsigned(
        &mut expressions,
        expression
          .as_deref()
          .map_or(0, |value| name_index(value) + 1),
      );
    }
    // The format repeats every binding for each disjoint range. Allow one
    // complete list, then at most the source length in repeated binding bytes.
    if expressions.len().saturating_mul(count - 1)
      > map
        .get_source_content(index)
        .expect("scope has source content")
        .len()
    {
      added_names.truncate(initial_names);
      continue;
    }
    scope.push_str(",C");
    encode_unsigned(&mut scope, u64::from(source.end.0));
    encode_unsigned(&mut scope, u64::from(source.end.1));
    scopes[index] = Some(scope.into());
    definitions[index] = Some(expressions);
  }

  let mut ranges = String::new();
  let mut previous_position = (0, 0);
  let mut previous_source = 0;
  for (index, start, end) in generated_ranges {
    let Some(expressions) = &definitions[index] else {
      continue;
    };
    if !ranges.is_empty() {
      ranges.push(',');
    }
    ranges.push('E');
    // A generated range start always references a definition. Its flags also
    // indicate whether the line changed since the preceding position.
    encode_unsigned(
      &mut ranges,
      if start.0 == previous_position.0 { 2 } else { 3 },
    );
    encode_position(&mut ranges, start, previous_position);
    encode_delta(&mut ranges, index as u64, previous_source);
    ranges.push('A'); // The only scope in the source has index zero.
    previous_source = index as u64;
    ranges.push_str(",G");
    ranges.push_str(expressions);
    ranges.push_str(",F");
    encode_position(&mut ranges, end, start);
    previous_position = end;
  }
  if ranges.is_empty() {
    return;
  }
  let mut map_names = map.names().to_vec();
  map_names.extend(added_names.into_iter().map(|name| name.to_owned().into()));
  map.set_names(map_names);
  map.set_scopes(scopes, vec![ranges.into()]);
}

fn collect_generated_ranges(
  source: &dyn Source,
  entries: &FxHashMap<&str, SourceEntry>,
  scopes: &[Option<SourceScopes>],
) -> Option<Vec<(usize, Position, Position)>> {
  let stream_indices = RefCell::new(FxHashMap::<u32, usize>::default());
  let mut ranges: Vec<(usize, Position, Position)> = Vec::new();
  let mut overlap = false;
  // The final mappings can omit unmapped text. Stream the actual mapped
  // spans so an open range cannot extend into a generated-only footer or gap.
  source.stream_chunks().stream(
    &MapOptions::new(true),
    &mut |chunk, mapping| {
      let (Some(chunk), Some(original)) = (chunk, mapping.original) else {
        return;
      };
      let Some(&index) = stream_indices.borrow().get(&original.source_index) else {
        return;
      };
      let scope = scopes[index].as_ref().expect("stream index has a scope");
      let position = (original.original_line - 1, original.original_column);
      // Chrome treats the encoded chain as authoritative. Leave both authored
      // and loader-generated nested scopes to its usual scope resolution.
      if is_nested_position(&scope.nested_scopes, position)
        || scope.generated_nested_positions.contains(&position)
      {
        return;
      }
      let start = generated_position(&mapping);
      let mut end = start;
      advance_position(&mut end, chunk);
      if start == end {
        return;
      }
      if let Some(last) = ranges.last_mut() {
        if last.2 > start {
          overlap = true;
          return;
        }
        if last.0 == index && last.2 == start {
          last.2 = end;
          return;
        }
      }
      ranges.push((index, start, end));
    },
    &mut |index, name, _| {
      if let Some(source_index) = entries
        .get(name.as_str())
        .and_then(|entry| entry.scope_index)
      {
        stream_indices.borrow_mut().insert(index, source_index);
      }
    },
    &mut |_, _| {},
  );
  (!overlap && !ranges.is_empty()).then_some(ranges)
}

fn parse_source<'a>(
  allocator: &'a Allocator,
  content: &'a str,
  lang: Lang,
  source_type: AstSourceType,
) -> Option<AstCtx<'a>> {
  let parse = |lang| {
    let result = Parser::init(
      allocator,
      content,
      Options {
        source_type,
        lang,
        ..Default::default()
      },
      NoTokenParserConfig,
    )
    .parse();
    result.diagnostics.is_empty().then_some(result.ast)
  };
  parse(lang).or_else(|| match lang {
    // Loaders can enable JSX in files without an x suffix.
    Lang::Js => parse(Lang::Jsx),
    Lang::Ts => parse(Lang::Tsx),
    _ => None,
  })
}

// Imports can be renamed or reordered by a loader. Match the module request
// and imported export before exposing a codegen expression under an authored name.
fn visit_value_imports<'a>(
  ast: &'a Ast<'_>,
  visit: &mut dyn FnMut(&'a str, (&'a str, Option<&'a str>)),
) {
  for stmt in ast.nodes(ast.root_program().body(ast)) {
    let StmtData::ImportDeclaration(decl) = ast.stmt_data(stmt) else {
      continue;
    };
    if decl.import_kind(ast) == ImportOrExportKind::Type
      || decl.phase(ast).is_some()
      || !decl.attributes(ast).is_empty()
    {
      continue;
    }
    let Some(request) = ast.get_wtf8(decl.source(ast).value(ast)).as_str() else {
      continue;
    };
    for item in ast.nodes(decl.specifiers(ast)) {
      let (local, export) = match ast.import_declaration_specifier_data(item) {
        ImportDeclarationSpecifierData::ImportSpecifier(spec) => {
          if spec.import_kind(ast) == ImportOrExportKind::Type {
            continue;
          }
          let name = match ast.module_export_name_data(spec.imported(ast)) {
            ModuleExportNameData::IdentifierName(id) => ast.get_utf8(id.name(ast)),
            ModuleExportNameData::StringLiteral(lit) => {
              let Some(name) = ast.get_wtf8(lit.value(ast)).as_str() else {
                continue;
              };
              name
            }
          };
          (spec.local(ast), Some(name))
        }
        ImportDeclarationSpecifierData::ImportDefaultSpecifier(spec) => {
          (spec.local(ast), Some("default"))
        }
        ImportDeclarationSpecifierData::ImportNamespaceSpecifier(spec) => (spec.local(ast), None),
      };
      visit(ast.get_utf8(local.name(ast)), (request, export));
    }
  }
}

fn authored_scopes(
  lang: Lang,
  content: &str,
  loader_output: &str,
  data: &CodeGenerationDataImportBindings,
  generated: &dyn Source,
  module_map: &SourceMap,
  source_index: u32,
) -> Option<SourceScopes> {
  let allocator = Allocator::new();
  let parsed = parse_source(&allocator, content, lang, AstSourceType::Module)?;
  let analyzed = analyze(
    parsed,
    AnalyzeOptions {
      check_syntax: SyntaxChecks::empty(),
    },
  );
  let (ast, semantic) = analyzed.semantic.into_parts();
  // SAFETY: We only read nodes owned by this parsed AST.
  let ast = unsafe { ast.ast() };
  let mut bindings = Vec::new();
  if content == loader_output {
    for (name, value) in &data.bindings {
      if semantic
        .binding(ScopeId::MODULE, name.as_bytes())
        .is_some_and(|id| {
          semantic.scope_of_symbol(id) == ScopeId::MODULE
            && semantic.symbol(id).flags.contains(SymbolFlags::IMPORT)
        })
      {
        bindings.push((name.to_string(), Some(value.clone())));
      }
    }
  } else {
    let parsed = parse_source(&allocator, loader_output, Lang::Js, AstSourceType::Module)?;
    let mut expressions = FxHashMap::default();
    // SAFETY: Each traversal uses only handles belonging to its own AST.
    visit_value_imports(unsafe { parsed.ast() }, &mut |local, key| {
      if let Some(value) = data.bindings.get(&Atom::from(local)) {
        let expr = expressions.entry(key).or_insert(Some(value));
        if *expr != Some(value) {
          *expr = None;
        }
      }
    });
    visit_value_imports(ast, &mut |local, key| {
      if let Some(Some(value)) = expressions.get(&key) {
        bindings.push((local.to_owned(), Some((*value).clone())));
      }
    });
  }
  if bindings.is_empty() {
    return None;
  }

  let authored_lines = SourceLines::new(content);
  let nested_scopes = nested_scope_ranges(ast, &semantic, content, 0)?;
  let mut locals = FxHashMap::default();
  // Include authored value declarations so DevTools can show them alongside
  // imports. A declaration without a matching generated binding is unavailable.
  for entry in semantic.iter_symbols() {
    if !is_local_value(entry.symbol.flags) || semantic.scope_of_symbol(entry.id) != ScopeId::MODULE
    {
      continue;
    }
    let name = ast.get_wtf8(entry.symbol.name).as_str()?;
    let index = bindings.len();
    bindings.push((name.to_owned(), None));
    for declaration in semantic.declarations(entry.id) {
      if is_local_value(declaration.flags)
        && let Some(position) = authored_lines.position(ast.span(declaration.node).start as usize)
      {
        locals.insert(position, index);
      }
    }
  }
  let generated_text = generated.source().into_string_lossy();
  let (body_start, body_end) = data.module_body?;
  let generated_allocator = Allocator::new();
  // Inspect the rewritten module body. Init fragments can wrap it in a
  // function for top-level await without introducing an authored scope.
  let generated_ast = parse_source(
    &generated_allocator,
    generated_text.get(body_start..body_end)?,
    Lang::Js,
    AstSourceType::Module,
  )?;
  let (generated_ast, generated_semantic) = analyze(
    generated_ast,
    AnalyzeOptions {
      check_syntax: SyntaxChecks::empty(),
    },
  )
  .semantic
  .into_parts();
  // SAFETY: We only read nodes owned by this parsed AST.
  let generated_ast = unsafe { generated_ast.ast() };
  if !locals.is_empty() {
    let generated_lines = SourceLines::new(&generated_text);
    match_local_values(
      &mut bindings,
      &locals,
      &authored_lines,
      &generated_lines,
      generated_declarations(
        generated_ast,
        &generated_semantic,
        &generated_lines,
        body_start,
      ),
      module_map,
      source_index,
    );
  }
  let generated_nested = nested_scope_ranges(
    generated_ast,
    &generated_semantic,
    &generated_text,
    body_start,
  )?;
  let generated_nested_positions =
    generated_nested_positions(module_map, source_index, &nested_scopes, &generated_nested);
  Some(SourceScopes {
    bindings,
    end: authored_lines.position(content.len())?,
    nested_scopes,
    generated_nested_positions,
  })
}

fn nested_scope_ranges(
  ast: &Ast<'_>,
  semantic: &Semantic<'_>,
  content: &str,
  body_start: usize,
) -> Option<Vec<(Position, Position)>> {
  let mut spans = semantic
    .iter_scopes()
    .filter_map(|entry| {
      let scope = entry.scope;
      (!matches!(scope.kind, ScopeKind::Global | ScopeKind::Module)).then(|| {
        let span = ast.span(scope.node);
        (
          body_start + span.start as usize,
          body_start + span.end as usize,
        )
      })
    })
    .collect::<Vec<_>>();
  spans.sort_unstable();

  let mut nested_scopes: Vec<(Position, Position)> = Vec::new();
  let mut position = (0, 0);
  let mut offset = 0;
  for (start, end) in spans {
    if start >= end || end <= offset {
      continue;
    }
    if start < offset {
      advance_position(&mut position, TextSpan::new(content.get(offset..end)?));
      nested_scopes.last_mut()?.1 = position;
    } else {
      advance_position(&mut position, TextSpan::new(content.get(offset..start)?));
      let start_position = position;
      advance_position(&mut position, TextSpan::new(content.get(start..end)?));
      nested_scopes.push((start_position, position));
    }
    offset = end;
  }
  Some(nested_scopes)
}

fn is_nested_position(scopes: &[(Position, Position)], position: Position) -> bool {
  let preceding = scopes.partition_point(|&(start, _)| start <= position);
  preceding > 0 && position < scopes[preceding - 1].1
}

fn generated_nested_positions(
  map: &SourceMap,
  source_index: u32,
  authored_nested: &[(Position, Position)],
  generated_nested: &[(Position, Position)],
) -> FxHashSet<Position> {
  let mut positions = FxHashSet::default();
  if generated_nested.is_empty() {
    return positions;
  }
  let mut mappings = map.decoded_mappings().peekable();
  while let Some(mapping) = mappings.next() {
    let Some(original) = mapping
      .original
      .filter(|original| original.source_index == source_index)
    else {
      continue;
    };
    let start = generated_position(&mapping);
    let line_end = (start.0 + 1, 0);
    let end = mappings
      .peek()
      .map_or(line_end, |next| generated_position(next).min(line_end));
    let index = generated_nested.partition_point(|&(_, nested_end)| nested_end <= start);
    let authored = (original.original_line - 1, original.original_column);
    if start < end
      && generated_nested
        .get(index)
        .is_some_and(|&(nested_start, _)| nested_start < end)
      && !is_nested_position(authored_nested, authored)
    {
      // An original position may be mapped more than once. If it lands in a
      // nested scope anywhere in the module, withhold module metadata there.
      positions.insert(authored);
    }
  }
  positions
}

fn is_local_value(flags: SymbolFlags) -> bool {
  flags.in_value_space()
    && !flags.intersects(SymbolFlags::ANY_IMPORT | SymbolFlags::AMBIENT | SymbolFlags::CONST_ENUM)
}

fn match_local_values(
  bindings: &mut [(String, Option<String>)],
  locals: &FxHashMap<Position, usize>,
  authored: &SourceLines<'_>,
  generated: &SourceLines<'_>,
  mut declarations: Vec<(Position, &str)>,
  map: &SourceMap,
  source_index: u32,
) {
  declarations.sort_unstable_by_key(|&(position, _)| position);

  let mut mappings = map.decoded_mappings().peekable();
  let mut active = None;
  let mut matched = vec![None; bindings.len()];
  for ((line, column), name) in declarations {
    while mappings
      .peek()
      .is_some_and(|mapping| generated_position(mapping) <= (line, column))
    {
      active = mappings.next();
    }
    let Some(mapping) = active.filter(|mapping| generated_position(mapping).0 == line) else {
      continue;
    };
    let Some(original) = mapping
      .original
      .filter(|original| original.source_index == source_index)
    else {
      continue;
    };
    let delta = column - mapping.generated_column;
    let Some(original_line) = original.original_line.checked_sub(1) else {
      continue;
    };
    let Some(original_column) = original.original_column.checked_add(delta) else {
      continue;
    };
    let Some(index) = locals.get(&(original_line, original_column)) else {
      continue;
    };
    // Unchanged stretches of text can have just one mapping at their start.
    // Interpolate only within a line and require the prefix and name to match.
    if delta != 0
      && (bindings[*index].0 != name
        || !generated
          .line(line)
          .encode_utf16()
          .skip(mapping.generated_column as usize)
          .take(delta as usize)
          .eq(
            authored
              .line(original_line)
              .encode_utf16()
              .skip(original.original_column as usize)
              .take(delta as usize),
          ))
    {
      continue;
    }
    let value = matched[*index].get_or_insert(Some(name));
    if *value != Some(name) {
      *value = None;
    }
  }
  for (binding, value) in bindings.iter_mut().zip(matched) {
    if let Some(name) = value {
      binding.1 = name.map(str::to_owned);
    }
  }
}

fn generated_declarations<'a>(
  ast: &'a Ast<'_>,
  semantic: &Semantic<'_>,
  source: &SourceLines<'_>,
  body_start: usize,
) -> Vec<(Position, &'a str)> {
  let root = ScopeId::program(ast.source_type());
  let mut declarations = Vec::new();
  for entry in semantic.iter_symbols() {
    if !is_local_value(entry.symbol.flags) || semantic.scope_of_symbol(entry.id) != root {
      continue;
    }
    let Some(name) = ast.get_wtf8(entry.symbol.name).as_str() else {
      continue;
    };
    for declaration in semantic.declarations(entry.id) {
      if let Some(position) =
        source.position(body_start + ast.span(declaration.node).start as usize)
      {
        declarations.push((position, name));
      }
    }
  }
  declarations
}

fn generated_position(mapping: &Mapping) -> Position {
  (mapping.generated_line - 1, mapping.generated_column)
}

struct SourceLines<'a> {
  text: &'a str,
  starts: Vec<usize>,
}

impl<'a> SourceLines<'a> {
  fn new(text: &'a str) -> Self {
    let starts = std::iter::once(0)
      .chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|offset| offset + 1))
      .collect();
    Self { text, starts }
  }

  fn position(&self, offset: usize) -> Option<Position> {
    let line = self.starts.partition_point(|&start| start <= offset) - 1;
    let column = utf16_len(self.text.get(self.starts[line]..offset)?);
    Some((line as u32, column as u32))
  }

  fn line(&self, line: u32) -> &str {
    let line = line as usize;
    self.starts.get(line).map_or("", |&start| {
      &self.text[start
        ..self
          .starts
          .get(line + 1)
          .copied()
          .unwrap_or(self.text.len())]
    })
  }
}

fn advance_position(position: &mut Position, text: TextSpan<'_>) {
  let end = get_generated_source_info(text);
  if end.generated_line == 1 {
    position.1 += end.generated_column;
  } else {
    position.0 += end.generated_line - 1;
    position.1 = end.generated_column;
  }
}

fn encode_position(out: &mut String, position: Position, previous: Position) {
  if position.0 == previous.0 {
    encode_unsigned(out, u64::from(position.1 - previous.1));
  } else {
    encode_unsigned(out, u64::from(position.0 - previous.0));
    encode_unsigned(out, u64::from(position.1));
  }
}

fn encode_delta(out: &mut String, index: u64, previous: u64) {
  encode_unsigned(
    out,
    2 * index.abs_diff(previous) + u64::from(index < previous),
  );
}

fn encode_unsigned(out: &mut String, mut value: u64) {
  const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  while value >= 32 {
    out.push(char::from(BASE64[(value as usize & 31) | 32]));
    value >>= 5;
  }
  out.push(char::from(BASE64[value as usize]));
}
