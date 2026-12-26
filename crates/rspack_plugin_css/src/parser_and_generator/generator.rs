use std::borrow::Cow;

use once_cell::sync::OnceCell;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkGraph, Compilation, Context, CssBuildInfo, CssExportType, CssLayer,
  CssModuleRenderCondition, DependenciesBlock, Dependency, DependencyCodeGeneration, DependencyId,
  DependencyType, ExportsInfoData, ExternalModule, GenerateContext, Module, ModuleArgument,
  ModuleId, ModuleIdentifier, ModuleInitFragments, RESERVED_IDENTIFIER, RuntimeGlobals, SourceType,
  TemplateContext, UsageState, UsedNameItem, css_module_render_conditions_identifier,
  rspack_sources::{BoxSource, OriginalSource, RawStringSource, ReplaceSource, Source, SourceExt},
  to_identifier,
};
use rspack_error::Result;
use rspack_intern::Atom;
use rspack_util::{concat_string, fx_hash::FxIndexMap, itoa, json_stringify, json_stringify_str};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use smol_str::SmolStr;

use super::walker::{CssExportRequirements, CssModuleGraphSink, CssModuleGraphWalker};
use crate::{
  css_exports::{
    css_export_dependency, css_export_name, find_css_export_target, find_export,
    resolve_imported_local_dashed_ident, resolve_imported_local_ident,
  },
  css_syntax::{escape_identifier, unescape_identifier},
  dependency::{
    CssExportKind, CssIcssExportDependency, CssIcssImportDependency, CssIcssSymbolDependency,
    CssIcssSymbolKind, CssImportDependency,
  },
  parser_and_generator::{
    CodeGenerationDataUnusedLocalIdent, CssExportsRef, CssSourceBuilder, get_used_exports,
  },
  utils::{
    RUNTIME_PUBLIC_PATH_MATCHER, css_generator_options, css_module_export_type,
    prepared_css_module_id_for_local_ident, replace_css_module_id_placeholder,
  },
};

fn css_javascript_source_map_module_name(module: &dyn Module, context: &Context) -> String {
  let identifier = module.readable_identifier(context);
  concat_string!("css ", identifier)
}

fn get_prepared_module_id<'id>(
  compilation: &Compilation,
  target_module: &dyn Module,
  self_module_id: ModuleIdentifier,
  self_prepared_module_id: &'id OnceCell<String>,
  imported_prepared_module_ids: &'id mut IdentifierMap<String>,
) -> &'id str {
  if target_module.identifier() == self_module_id {
    self_prepared_module_id
      .get_or_init(|| prepared_css_module_id_for_local_ident(compilation, target_module))
      .as_str()
  } else {
    imported_prepared_module_ids
      .entry(target_module.identifier())
      .or_insert_with(|| prepared_css_module_id_for_local_ident(compilation, target_module))
      .as_str()
  }
}

fn render_dependency_template(
  dependency: &dyn DependencyCodeGeneration,
  source: &mut ReplaceSource,
  context: &mut TemplateContext,
) {
  // Some dependencies only contribute to hashing. ICSS imports, for example,
  // are expanded by this generator and do not have a source template.
  let Some(template_type) = dependency.dependency_template() else {
    return;
  };
  if let Some(template) = context.compilation.get_dependency_template(template_type) {
    template.render(dependency, source, context)
  } else {
    panic!(
      "Can not find dependency template of {:?}",
      dependency.dependency_template()
    );
  }
}

// Both representations are collected during the same dependency traversal.
// Each temporary result is moved into its parent when the traversal returns.
#[derive(Default)]
pub(super) struct CssExportValue<'a> {
  css: Option<Vec<Cow<'a, str>>>,
  js: Option<Vec<Cow<'a, str>>>,
}

impl<'a> CssExportValue<'a> {
  fn append_text(&mut self, text: Cow<'a, str>, requirements: CssExportRequirements) {
    if requirements.js {
      self
        .js
        .get_or_insert_with(Vec::new)
        .push(Cow::Owned(json_stringify_str(&text)));
    }
    if requirements.css {
      self.css.get_or_insert_with(Vec::new).push(text);
    }
  }
}

fn is_plain_local_export(dependency: &CssIcssExportDependency) -> bool {
  matches!(
    dependency.kind,
    CssExportKind::LocalIdent | CssExportKind::LocalDashedIdent
  ) && dependency.composes.is_empty()
}

fn should_lookup_used_export_names(
  exports_info: &ExportsInfoData,
  used_export_count: usize,
) -> bool {
  // For sparse tree-shaken modules, probing only the used keys is cheaper than
  // scanning every export entry in `exports_info`.
  if used_export_count < exports_info.exports().len() / 2 {
    return true;
  }
  exports_info.other_exports_info().used_name().is_some()
    || exports_info
      .exports()
      .values_unordered()
      .any(|export| export.used_name().is_some())
}

pub(crate) struct CssModuleGenerator<'a, 'g> {
  css_output: ReplaceSource,
  js_output: HashMap<DependencyId, String>,
  prepared_exports: Option<(CssExportsRef<'a>, bool)>,
  module: &'a dyn Module,
  css_build_info: &'a CssBuildInfo,
  generate_context: &'a mut GenerateContext<'g>,
  with_hmr: bool,
  export_type: Option<CssExportType>,
  exports_only: bool,
  es_module: bool,
  module_argument: Option<&'static str>,
  css_inject_style: Option<String>,
  css_style_sheet: Option<String>,
  prepared_module_id: OnceCell<String>,
  css_output_prepared: bool,
  used_local_idents: HashSet<DependencyId>,
  outputs_prepared: bool,
}

impl<'a, 'g> CssModuleGenerator<'a, 'g> {
  pub fn new(
    source: BoxSource,
    module: &'a dyn Module,
    css_build_info: &'a CssBuildInfo,
    generate_context: &'a mut GenerateContext<'g>,
    with_hmr: bool,
    es_module: bool,
  ) -> Self {
    let generator_options = css_generator_options(generate_context.module_generator_options);

    Self {
      css_output: ReplaceSource::new(source),
      js_output: Default::default(),
      prepared_exports: None,
      module,
      css_build_info,
      generate_context,
      with_hmr,
      export_type: css_module_export_type(module),
      exports_only: generator_options
        .exports_only
        .expect("should have exports_only"),
      es_module,
      module_argument: None,
      css_inject_style: None,
      css_style_sheet: None,
      prepared_module_id: OnceCell::new(),
      css_output_prepared: false,
      used_local_idents: Default::default(),
      outputs_prepared: false,
    }
  }

  fn replace_self_module_id_placeholder<'b>(&self, local_ident: &'b str) -> Cow<'b, str> {
    replace_css_module_id_placeholder(local_ident, || {
      self
        .prepared_module_id
        .get_or_init(|| {
          prepared_css_module_id_for_local_ident(self.generate_context.compilation, self.module)
        })
        .as_str()
    })
  }

  fn module_argument(&mut self) -> &'static str {
    self.module_argument.get_or_insert_with(|| {
      self
        .generate_context
        .runtime_template
        .render_module_argument(ModuleArgument::Module)
    })
  }

  fn css_inject_style(&mut self) -> &str {
    self.css_inject_style.get_or_insert_with(|| {
      self
        .generate_context
        .runtime_template
        .render_runtime_globals(&RuntimeGlobals::CSS_INJECT_STYLE)
    })
  }

  fn css_style_sheet(&mut self) -> &str {
    self.css_style_sheet.get_or_insert_with(|| {
      self
        .generate_context
        .runtime_template
        .render_runtime_globals(&RuntimeGlobals::CSS_STYLE_SHEET)
    })
  }

  fn take_used_css_exports_with_default_flag(&mut self) -> (CssExportsRef<'a>, bool) {
    self
      .prepared_exports
      .take()
      .unwrap_or_else(|| self.collect_used_css_exports_with_default_flag())
  }

  fn take_used_css_exports(&mut self) -> CssExportsRef<'a> {
    self.take_used_css_exports_with_default_flag().0
  }

  fn collect_raw_used_css_exports<'b>(&self) -> CssExportsRef<'b>
  where
    'a: 'b,
    'g: 'b,
  {
    let identifier = self.module.identifier();
    let runtime = self.generate_context.runtime;
    let exports_info_artifact = &self.generate_context.compilation.exports_info_artifact;
    get_used_exports(
      self.css_build_info,
      self.generate_context.compilation.get_module_graph(),
      identifier,
      runtime,
      exports_info_artifact,
    )
    .unwrap_or_default()
  }

  fn collect_used_css_exports_with_default_flag<'b>(&self) -> (CssExportsRef<'b>, bool)
  where
    'a: 'b,
    'g: 'b,
  {
    let mut exports = self.collect_raw_used_css_exports();
    let had_default_export = if matches!(
      self.export_type,
      Some(CssExportType::Text | CssExportType::CssStyleSheet)
    ) {
      // `exportType: "text"` and `"css-style-sheet"` reserve the JS `default`
      // export for the stylesheet value rather than a `.default` CSS export.
      exports.shift_remove("default").is_some()
    } else {
      false
    };
    (exports, had_default_export)
  }

  pub(crate) fn generate_css_source(mut self) -> Result<BoxSource> {
    self
      .generate_context
      .runtime_template
      .runtime_requirements_mut()
      .insert(RuntimeGlobals::HAS_CSS_MODULES);
    let source = self.render_css_module_source()?;
    self.store_unused_local_idents();
    Ok(source)
  }

  pub fn generate_javascript_source(mut self) -> Result<BoxSource> {
    let generated_source = match self.export_type {
      Some(CssExportType::Text) => {
        let style_imports = self.render_style_imports(false)?;
        let css = self.css_text_expr_with_imports()?;
        prepend_code(style_imports, self.generate_css_text_exports(&css)?)
      }
      Some(CssExportType::CssStyleSheet) => {
        let style_imports = self.render_style_imports(false)?;
        let css = self.css_text_expr_with_imports()?;
        prepend_code(style_imports, self.generate_css_style_sheet_exports(&css)?)
      }
      Some(CssExportType::Style) if !self.exports_only => {
        let imports = self.render_style_imports(true)?;
        let css_source = self.render_css_module_source()?;
        let css = self.css_text_expr(css_source, &[]);
        let inject_style = self.render_css_inject_style(&css);
        let exports = self.generate_js_exports()?;
        concat_string!(imports, inject_style, exports)
      }
      _ => {
        let style_imports = self.render_style_imports(false)?;
        prepend_code(style_imports, self.generate_js_exports()?)
      }
    };
    self.store_unused_local_idents();
    if self.module.build_result().source_map_kind.enabled() {
      let source_name = css_javascript_source_map_module_name(
        self.module,
        &self.generate_context.compilation.options.context,
      );
      Ok(OriginalSource::new(generated_source, source_name).boxed())
    } else {
      Ok(RawStringSource::from(generated_source).boxed())
    }
  }

  fn generate_js_exports(&mut self) -> Result<String> {
    let used_exports = self.take_used_css_exports();
    self.prepare_outputs(false, &used_exports)?;
    if self.generate_context.concatenation_scope.is_some() {
      return self.concat_css_exports_inner(None, used_exports);
    }

    let (ns_obj, left, right) = self.render_namespace_object_parts();
    let exports_str = if !used_exports.is_empty() {
      let (decl_name, exports_string) = self.stringified_exports(used_exports);
      let hmr_code = self.render_exports_hmr(decl_name);
      let module_argument = self.module_argument();
      concat_string!(
        exports_string,
        "\n",
        hmr_code,
        "\n",
        ns_obj,
        left,
        module_argument,
        ".exports = ",
        decl_name,
        right,
        ";\n"
      )
    } else {
      let hmr_code = self.render_accept_hmr();
      let module_argument = self.module_argument();
      concat_string!(
        ns_obj,
        left,
        module_argument,
        ".exports = {}",
        right,
        ";\n",
        hmr_code
      )
    };

    Ok(exports_str)
  }

  fn child_generator<'b>(
    &'b mut self,
    source: BoxSource,
    module: &'b dyn Module,
    css_build_info: &'b CssBuildInfo,
  ) -> CssModuleGenerator<'b, 'g> {
    CssModuleGenerator::new(
      source,
      module,
      css_build_info,
      self.generate_context,
      self.with_hmr,
      self.es_module,
    )
  }

  pub(crate) fn render_css_module_source(&mut self) -> Result<BoxSource> {
    let (used_exports, had_default_export) = self.take_used_css_exports_with_default_flag();
    self.prepare_outputs(true, &used_exports)?;
    if self.generate_context.requested_source_type == SourceType::JavaScript {
      self.prepared_exports = Some((used_exports, had_default_export));
    }
    Ok(
      std::mem::replace(
        &mut self.css_output,
        ReplaceSource::new(RawStringSource::from("")),
      )
      .boxed(),
    )
  }

  fn prepare_outputs(&mut self, render_css: bool, used_exports: &CssExportsRef<'_>) -> Result<()> {
    if self.outputs_prepared && (!render_css || self.css_output_prepared) {
      return Ok(());
    }
    self.outputs_prepared = true;

    let roots = self.collect_css_export_roots(render_css, used_exports);
    let css_values = self.visit_css_exports(roots)?;
    if render_css {
      self.render_css_dependencies(&css_values);
      self.css_output_prepared = true;
    }
    Ok(())
  }

  fn collect_css_export_roots(
    &mut self,
    render_css: bool,
    used_exports: &CssExportsRef<'_>,
  ) -> FxIndexMap<DependencyId, CssExportRequirements> {
    let emit_js = self.generate_context.requested_source_type == SourceType::JavaScript;
    let mut roots = FxIndexMap::default();
    // Used exports keep local identifiers alive without needing their CSS value.
    // Only ICSS references that rewrite CSS request the expanded CSS value.
    self.used_local_idents.reserve(used_exports.len());
    for dependency in used_exports.values() {
      if is_plain_local_export(dependency) {
        self.used_local_idents.insert(*dependency.id());
        continue;
      }
      roots.insert(
        *dependency.id(),
        CssExportRequirements {
          css: false,
          js: emit_js,
        },
      );
    }
    for dependency in self.module.get_dependencies() {
      if let Some(symbol) = dependency.downcast_ref::<CssIcssSymbolDependency>()
        && symbol.kind != CssIcssSymbolKind::LocalDeclaration
      {
        // Local symbols such as `animation: spin` keep their definitions alive
        // even though rendering the use only needs the generated identifier.
        let needs_css_value = match symbol.kind {
          CssIcssSymbolKind::IcssReference => true,
          CssIcssSymbolKind::IcssSelectorReference => {
            resolve_imported_local_ident(self.generate_context.compilation, symbol.target).is_none()
          }
          _ => false,
        };
        roots.entry(symbol.target).or_default().css |= render_css && needs_css_value;
      }
    }
    roots
  }

  fn visit_css_exports(
    &mut self,
    roots: FxIndexMap<DependencyId, CssExportRequirements>,
  ) -> Result<HashMap<DependencyId, Option<String>>> {
    let mut walker = CssModuleGraphWalker::new(self.generate_context.compilation);
    let mut css_values = HashMap::default();
    for (id, requirements) in roots {
      let mut value = walker.visit_css_export_dependency(self, id, requirements, true)?;
      if requirements.js {
        if value.js.is_none() {
          // A pure self-import cycle still needs a valid runtime expression.
          value.js = walker
            .visit_css_export_dependency(
              self,
              id,
              CssExportRequirements {
                css: false,
                js: true,
              },
              false,
            )?
            .js;
        }
        self.js_output.insert(
          id,
          value
            .js
            .map_or_else(|| json_stringify_str(""), |parts| parts.join(" + ")),
        );
      }
      if requirements.css {
        css_values.insert(id, value.css.map(|parts| parts.join("")));
      }
    }
    Ok(css_values)
  }

  fn render_local_ident(
    compilation: &Compilation,
    module: &dyn Module,
    definition: &CssIcssExportDependency,
    self_module_id: ModuleIdentifier,
    self_prepared_module_id: &OnceCell<String>,
    imported_prepared_module_ids: &mut IdentifierMap<String>,
  ) -> String {
    let (target_module, target_definition) = match definition.kind {
      CssExportKind::ImportedSelector { import } => {
        resolve_imported_local_ident(compilation, import).unwrap_or((module, definition))
      }
      _ => (module, definition),
    };
    escape_identifier(&replace_css_module_id_placeholder(
      &target_definition.value,
      move || {
        get_prepared_module_id(
          compilation,
          target_module,
          self_module_id,
          self_prepared_module_id,
          imported_prepared_module_ids,
        )
      },
    ))
    .into_owned()
  }

  fn render_local_ident_cached<'c>(
    local_idents: &'c mut HashMap<DependencyId, String>,
    compilation: &Compilation,
    target_module: &dyn Module,
    target_definition: &CssIcssExportDependency,
    self_module_id: ModuleIdentifier,
    self_prepared_module_id: &OnceCell<String>,
    imported_prepared_module_ids: &mut IdentifierMap<String>,
  ) -> &'c str {
    local_idents
      .entry(*target_definition.id())
      .or_insert_with(|| {
        Self::render_local_ident(
          compilation,
          target_module,
          target_definition,
          self_module_id,
          self_prepared_module_id,
          imported_prepared_module_ids,
        )
      })
      .as_str()
  }

  fn render_css_dependencies(&mut self, css_values: &HashMap<DependencyId, Option<String>>) {
    let mut local_idents = HashMap::default();
    local_idents.reserve(self.used_local_idents.len());
    let mut imported_prepared_module_ids = IdentifierMap::default();
    let prepared_module_id = &self.prepared_module_id;
    let mut init_fragments = ModuleInitFragments::default();
    let mut context = TemplateContext {
      compilation: self.generate_context.compilation,
      module: self.module,
      runtime: self.generate_context.runtime,
      init_fragments: &mut init_fragments,
      emitted_imports: None,
      concatenation_scope: self.generate_context.concatenation_scope.take(),
      data: self.generate_context.data,
      runtime_template: self.generate_context.runtime_template,
    };
    let self_module_id = context.module.identifier();
    // Keep each source occurrence in parser order, including imports and URLs.
    // Grouping replacements by definition makes ReplaceSource repeatedly shift
    // its sorted replacement vector for interleaved occurrences.
    for dependency in self.module.get_dependencies() {
      if let Some(symbol) = dependency.downcast_ref::<CssIcssSymbolDependency>() {
        let value = match symbol.kind {
          CssIcssSymbolKind::LocalDeclaration
          | CssIcssSymbolKind::LocalReference
          | CssIcssSymbolKind::LocalGridStart
          | CssIcssSymbolKind::LocalGridEnd => {
            let ident = local_idents.entry(symbol.target).or_insert_with(|| {
              let definition =
                css_export_dependency(context.compilation.get_module_graph(), &symbol.target);
              Self::render_local_ident(
                context.compilation,
                context.module,
                definition,
                self_module_id,
                prepared_module_id,
                &mut imported_prepared_module_ids,
              )
            });
            Some(ident.as_str())
          }
          CssIcssSymbolKind::IcssReference => {
            css_values.get(&symbol.target).and_then(Option::as_deref)
          }
          CssIcssSymbolKind::IcssSelectorReference => {
            if let Some((target_module, target_definition)) =
              resolve_imported_local_ident(context.compilation, symbol.target)
            {
              Some(Self::render_local_ident_cached(
                &mut local_idents,
                context.compilation,
                target_module,
                target_definition,
                self_module_id,
                prepared_module_id,
                &mut imported_prepared_module_ids,
              ))
            } else {
              css_values.get(&symbol.target).and_then(Option::as_deref)
            }
          }
          CssIcssSymbolKind::IcssDashedReference => {
            resolve_imported_local_dashed_ident(context.compilation, symbol.target).map(
              |(target_module, target_definition)| {
                Self::render_local_ident_cached(
                  &mut local_idents,
                  context.compilation,
                  target_module,
                  target_definition,
                  self_module_id,
                  prepared_module_id,
                  &mut imported_prepared_module_ids,
                )
              },
            )
          }
        };
        if let Some(value) = value {
          let mut value = value.to_owned();
          match symbol.kind {
            CssIcssSymbolKind::LocalGridStart => value.push_str("-start"),
            CssIcssSymbolKind::LocalGridEnd => value.push_str("-end"),
            _ => {}
          }
          let range = symbol
            .range()
            .expect("CSS symbol should have a source range");
          self.css_output.replace(range.start, range.end, value, None);
        }
      } else if dependency.dependency_type() != &DependencyType::CssIcssExport
        && let Some(dependency) = dependency.as_dependency_code_generation()
      {
        render_dependency_template(dependency, &mut self.css_output, &mut context);
      }
    }
    for dependency in &self.module.build_result().presentational_dependencies {
      render_dependency_template(dependency.as_ref(), &mut self.css_output, &mut context);
    }
    self.generate_context.concatenation_scope = context.concatenation_scope.take();
  }

  fn store_unused_local_idents(&mut self) {
    let Some(local_names) = self.css_build_info.local_names() else {
      return;
    };
    let compilation = self.generate_context.compilation;
    let runtime = self.generate_context.runtime;
    let graph = compilation.get_module_graph();
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_optional(&self.module.identifier())
      .map(|info| info.as_data(&compilation.exports_info_artifact));
    let idents = local_names
      .values()
      .filter(|id| !self.used_local_idents.contains(id))
      .filter_map(|id| {
        let dep = css_export_dependency(graph, id);
        if let CssExportKind::ImportedSelector { import } = dep.kind
          && resolve_imported_local_ident(compilation, import).is_some()
        {
          return None;
        }
        // A same-named class or @value keeps the public export slot while
        // `var(--name from ...)` still resolves to this dashed ident and marks
        // that export name as used.
        if dep.kind == CssExportKind::LocalDashedIdent {
          let export_name = css_export_name(self.module, &dep.name);
          let is_used = exports_info.as_ref().is_none_or(|info| {
            info
              .get_read_only_export_info(&Atom::from(export_name.as_str()))
              .get_used(runtime)
              != UsageState::Unused
          });
          if is_used {
            return None;
          }
        }
        Some(dep.value.clone())
      })
      .collect();
    // Only the top-level generator publishes data; children share its context
    // but track identifiers belonging to their own module.
    self
      .generate_context
      .data
      .insert(CodeGenerationDataUnusedLocalIdent { idents });
  }

  fn css_text_expr_with_imports(&mut self) -> Result<String> {
    let has_css_imports = self.module.get_dependencies().iter().any(|dependency| {
      matches!(
        dependency.dependency_type(),
        DependencyType::CssImport | DependencyType::CssIcssImport
      )
    });
    let render_conditions = self
      .css_build_info
      .render_conditions()
      .cloned()
      .collect::<Vec<_>>();
    if !has_css_imports {
      let css_source = self.render_css_module_source()?;
      return Ok(self.css_text_expr(css_source, &render_conditions));
    }

    let mut walker = CssModuleGraphWalker::new(self.generate_context.compilation);
    let mut builder = CssSourceBuilder::new(false);
    self.render_ordered_css_sources(&mut walker, &mut builder, &render_conditions)?;
    Ok(json_stringify_str(
      &builder.into_css_text(&self.generate_context.compilation.options),
    ))
  }

  fn render_ordered_css_sources(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    builder: &mut CssSourceBuilder,
    render_conditions: &[CssModuleRenderCondition],
  ) -> Result<()> {
    if render_conditions.is_empty() {
      self.render_css_import_sources(walker, builder)?;
      self.push_own_css_source(builder)
    } else {
      let mut inner_builder = CssSourceBuilder::new(false);
      self.render_css_import_sources(walker, &mut inner_builder)?;
      self.push_own_css_source(&mut inner_builder)?;
      builder.push_builder(inner_builder, render_conditions);
      Ok(())
    }
  }

  fn push_own_css_source(&mut self, builder: &mut CssSourceBuilder) -> Result<()> {
    let css_source = self.render_css_module_source()?;
    if !css_source.source().is_empty() {
      if self.css_build_info.has_charset {
        builder.set_has_charset();
      }
      builder.push_css_source(css_source, &[], self.css_build_info.has_charset);
    }
    Ok(())
  }

  fn render_css_import_sources(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    builder: &mut CssSourceBuilder,
  ) -> Result<()> {
    let module = self.module;
    let mut sink = CssSourceSink::new(self, builder);
    walker.walk_css_imports(&mut sink, module, true)
  }

  fn css_text_expr(
    &mut self,
    css_source: BoxSource,
    render_conditions: &[CssModuleRenderCondition],
  ) -> String {
    let mut builder = CssSourceBuilder::new(self.css_build_info.has_charset);
    builder.push_css_source(
      css_source,
      render_conditions,
      self.css_build_info.has_charset,
    );
    self.css_builder_expr(builder)
  }

  fn css_builder_expr(&mut self, builder: CssSourceBuilder) -> String {
    let css_text =
      json_stringify_str(&builder.into_css_text(&self.generate_context.compilation.options));
    let css_expression = RUNTIME_PUBLIC_PATH_MATCHER.replace_with(&css_text, || {
      let public_path = self
        .generate_context
        .runtime_template
        .render_runtime_globals(&RuntimeGlobals::PUBLIC_PATH);
      Cow::Owned(format!("\" + {public_path} + \""))
    });
    match css_expression {
      Cow::Borrowed(_) => css_text,
      Cow::Owned(expression) => expression,
    }
  }

  fn render_require_call_parts(&mut self) -> (String, &'static str, &'static str) {
    (
      self
        .generate_context
        .runtime_template
        .render_runtime_globals(&RuntimeGlobals::REQUIRE),
      "(",
      ")",
    )
  }

  fn render_namespace_object_parts(&mut self) -> (String, &'static str, &'static str) {
    let exports_info = self
      .generate_context
      .compilation
      .exports_info_artifact
      .get_exports_info_data(&self.module.identifier());
    if !self.es_module
      || exports_info
        .other_exports_info()
        .get_used(self.generate_context.runtime)
        == UsageState::Unused
    {
      return (String::new(), "", "");
    }

    (
      self
        .generate_context
        .runtime_template
        .render_runtime_globals(&RuntimeGlobals::MAKE_NAMESPACE_OBJECT),
      "(",
      ")",
    )
  }

  fn render_require_property_access(
    &mut self,
    module_identifier: ModuleIdentifier,
    property: &str,
  ) -> String {
    let module_id = json_stringify(
      ChunkGraph::get_module_id(
        &self.generate_context.compilation.module_ids_artifact,
        module_identifier,
      )
      .expect("should have module"),
    );
    let (require, require_left, require_right) = self.render_require_call_parts();
    concat_string!(
      require,
      require_left,
      module_id,
      require_right,
      "[",
      property,
      "]"
    )
  }

  fn stringified_used_export_name(
    &self,
    module_identifier: ModuleIdentifier,
    ident: &str,
    should_unescape: bool,
  ) -> String {
    let exports_info = self
      .generate_context
      .compilation
      .exports_info_artifact
      .get_exports_info_data(&module_identifier);
    let used_name = exports_info
      .get_read_only_export_info(&Atom::from(ident))
      .get_used_name(None, self.generate_context.runtime);
    match used_name {
      Some(UsedNameItem::Str(name)) if should_unescape => {
        json_stringify_str(&unescape_identifier(name.as_str()))
      }
      Some(UsedNameItem::Str(name)) => json_stringify_str(name.as_str()),
      _ if should_unescape => json_stringify_str(&unescape_identifier(ident)),
      _ => json_stringify_str(ident),
    }
  }

  fn render_style_imports(&mut self, embed_imports: bool) -> Result<String> {
    if self.exports_only {
      return Ok(String::new());
    }
    let has_relevant_deps = self.module.get_dependencies().iter().any(|dep| {
      matches!(
        dep.dependency_type(),
        DependencyType::CssImport | DependencyType::CssIcssImport
      )
    });
    if !has_relevant_deps {
      return Ok(String::new());
    }
    let mut walker = CssModuleGraphWalker::new(self.generate_context.compilation);
    let mut sink = CssStyleSink {
      generator: self,
      embed_imports,
      visited: HashSet::default(),
      visited_style_requires: IdentifierSet::default(),
      required: IdentifierSet::default(),
      code: String::new(),
      require: None,
      anonymous_layer_builders: Vec::new(),
    };
    let module = sink.generator.module;
    walker.walk_css_imports(&mut sink, module, true)?;
    Ok(sink.code)
  }

  fn render_css_inject_style(&mut self, css: &str) -> String {
    let module_id = ChunkGraph::get_module_id(
      &self.generate_context.compilation.module_ids_artifact,
      self.module.identifier(),
    )
    .map_or_else(
      || {
        self
          .module
          .readable_identifier(&self.generate_context.compilation.options.context)
          .into_owned()
      },
      |id| id.to_string(),
    );

    self.render_inject_style_call(json_stringify_str(&module_id), css)
  }

  fn render_inject_style_call(&mut self, module_id: String, css: &str) -> String {
    let css_inject_style = self.css_inject_style();
    concat_string!(css_inject_style, "(", module_id, ", ", css, ");\n")
  }

  fn generate_css_style_sheet_exports(&mut self, css: &str) -> Result<String> {
    let css_style_sheet = self.css_style_sheet();
    let css_style_sheet_expr = concat_string!(css_style_sheet, "(", css, ")");
    if self.generate_context.concatenation_scope.is_some() {
      return self.concat_css_exports_with_default(Some(css_style_sheet_expr));
    }

    let sheet_code = concat_string!("var __css_style_sheet = ", css_style_sheet_expr, ";\n");

    Ok(self.generate_css_default_exports(&sheet_code, "__css_style_sheet"))
  }

  fn generate_css_text_exports(&mut self, css: &str) -> Result<String> {
    if self.generate_context.concatenation_scope.is_some() {
      return self.concat_css_exports_with_default(Some(css.to_string()));
    }

    Ok(self.generate_css_default_exports("", css))
  }

  fn generate_css_default_exports(&mut self, prelude: &str, default_expr: &str) -> String {
    let module_argument = self.module_argument();
    let (ns_obj, left, right) = self.render_namespace_object_parts();

    let (used_exports, had_default_export) = self.take_used_css_exports_with_default_flag();

    if !used_exports.is_empty() {
      let (decl_name, exports_string) = self.stringified_exports(used_exports);
      concat_string!(
        prelude,
        exports_string,
        "\n",
        ns_obj,
        left,
        module_argument,
        ".exports = Object.assign({}, ",
        decl_name,
        ")",
        right,
        ";\n",
        module_argument,
        ".exports.default = ",
        default_expr,
        ";\n"
      )
    } else if self.es_module || had_default_export {
      concat_string!(
        prelude,
        ns_obj,
        left,
        module_argument,
        ".exports = {\n\t\"default\": ",
        default_expr,
        "\n}",
        right,
        ";\n"
      )
    } else {
      concat_string!(prelude, module_argument, ".exports = ", default_expr, ";\n")
    }
  }

  fn concat_css_exports_with_default(&mut self, default_expr: Option<String>) -> Result<String> {
    let exports = self.take_used_css_exports();
    self.concat_css_exports_inner(default_expr, exports)
  }

  fn concat_css_exports_inner<'b>(
    &mut self,
    default_expr: Option<String>,
    exports: FxIndexMap<&'b str, &'b CssIcssExportDependency>,
  ) -> Result<String> {
    if self.generate_context.concatenation_scope.is_none() {
      return Ok(String::new());
    }

    let module = self.module;
    let compilation = self.generate_context.compilation;
    let runtime = self.generate_context.runtime;
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(&module.identifier());
    let mut used_identifiers = HashSet::default();
    let mut source = String::new();

    if let Some(default_expr) = default_expr {
      let export_info = exports_info.get_read_only_export_info(&Atom::from("default"));
      if let Some(UsedNameItem::Str(used_name)) = export_info.get_used_name(None, runtime) {
        source.push_str(&self.register_concat_export(
          "default",
          &default_expr,
          &used_name,
          &mut used_identifiers,
        ));
      }
    }

    let lookup_used_names = should_lookup_used_export_names(exports_info, exports.len());

    for (key, dependency) in exports {
      let used_name: Cow<'_, str> = if lookup_used_names {
        let export_info = exports_info.get_read_only_export_info(&Atom::from(key));
        match export_info.get_used_name(None, runtime) {
          Some(UsedNameItem::Str(name)) => Cow::Owned(name.to_string()),
          _ => Cow::Borrowed(key),
        }
      } else {
        Cow::Borrowed(key)
      };

      let content = self.render_css_export_content(dependency).into_owned();
      source.push_str(&self.register_concat_export(
        key,
        &content,
        &used_name,
        &mut used_identifiers,
      ));
    }

    Ok(source)
  }

  fn register_concat_export(
    &mut self,
    key: &str,
    content: &str,
    used_name: &str,
    used_identifiers: &mut HashSet<SmolStr>,
  ) -> String {
    let mut identifier = to_identifier(used_name).into_owned();
    if identifier.is_empty() || RESERVED_IDENTIFIER.contains(identifier.as_str()) {
      identifier = concat_string!("_", identifier);
    }
    let base_identifier = identifier.clone();
    let mut i = 0;
    while used_identifiers.contains(identifier.as_str()) {
      let mut i_buffer = itoa::Buffer::new();
      let i_str = i_buffer.format(i);
      identifier = concat_string!(base_identifier, i_str);
      i += 1;
    }

    let export_source = concat_string!("var ", identifier, " = ", content, ";\n");
    used_identifiers.insert(SmolStr::new(&identifier));
    let Some(ref mut scope) = self.generate_context.concatenation_scope else {
      unreachable!();
    };
    scope.register_export(
      key.into(),
      rspack_core::ConcatenatedExport::Value(identifier.into()),
    );
    export_source
  }

  fn render_css_export_content<'b>(
    &'b self,
    dependency: &'b CssIcssExportDependency,
  ) -> Cow<'b, str> {
    if is_plain_local_export(dependency) {
      return Cow::Owned(json_stringify_str(
        &self.replace_self_module_id_placeholder(&dependency.value),
      ));
    }
    Cow::Borrowed(
      self
        .js_output
        .get(dependency.id())
        .expect("CSS export should be collected before rendering JavaScript")
        .as_str(),
    )
  }

  fn visit_imported_css_export(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    target: &dyn Module,
    id: DependencyId,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
  ) -> Result<CssExportValue<'g>> {
    let build_info = target.build_info();
    let Some(css_build_info) = build_info.css.as_deref() else {
      return Ok(CssExportValue::default());
    };
    let source = if requirements.css {
      target
        .build_result()
        .source
        .as_ref()
        .expect("CSS module should have a source")
        .clone()
    } else {
      RawStringSource::from_static("").boxed()
    };
    let mut child = self.child_generator(source, target, css_build_info);
    // The walker owns cycle detection across modules. The child generator only
    // tracks local output and identifier usage for its module.
    let value =
      walker.visit_css_export_dependency(&mut child, id, requirements, follow_self_imports)?;
    Ok(value)
  }

  fn render_css_import_expression(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    id: DependencyId,
    import_name: &str,
    css_value: &mut Option<Vec<Cow<'g, str>>>,
  ) -> Result<String> {
    if self.generate_context.concatenation_scope.is_some() {
      return self.render_concat_reexport(walker, import_name, &id, css_value);
    }

    let (target_identifier, export_name) = {
      let compilation = self.generate_context.compilation;
      let target =
        find_css_export_target(compilation, &id).expect("CSS import should resolve to a module");
      (target.identifier(), css_export_name(target, import_name))
    };
    let used_name = self.stringified_used_export_name(target_identifier, &export_name, true);
    Ok(self.render_require_property_access(target_identifier, &used_name))
  }

  fn render_concat_reexport(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    ident: &str,
    id: &DependencyId,
    css_value: &mut Option<Vec<Cow<'g, str>>>,
  ) -> Result<String> {
    let compilation = self.generate_context.compilation;
    let module = self.module;
    let module_graph = compilation.get_module_graph();
    let current_module_identifier = module.identifier();
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let current_module_chunks =
      if chunk_graph.get_number_of_module_chunks(current_module_identifier) > 0 {
        Some(chunk_graph.get_module_chunks(current_module_identifier))
      } else {
        None
      };
    let candidate_priority = |target: &dyn Module| {
      let target_identifier = target.identifier();
      let supports_javascript = target
        .source_types(module_graph)
        .contains(&SourceType::JavaScript);
      let shares_chunk = current_module_chunks.is_some_and(|current_chunks| {
        chunk_graph.get_number_of_module_chunks(target_identifier) > 0
          && chunk_graph
            .get_module_chunks(target_identifier)
            .iter()
            .any(|chunk| current_chunks.contains(chunk))
      });
      (
        supports_javascript,
        shares_chunk,
        ChunkGraph::get_module_id(&compilation.module_ids_artifact, target_identifier).is_some(),
      )
    };
    let from = module_graph
      .get_module_by_dependency_id(id)
      .and_then(|target| {
        if target
          .source_types(module_graph)
          .contains(&SourceType::JavaScript)
        {
          Some(target)
        } else {
          let target_name_for_condition = target.name_for_condition();
          module_graph
            .modules()
            .filter_map(|(_, candidate)| {
              (candidate.name_for_condition() == target_name_for_condition
                && candidate
                  .source_types(module_graph)
                  .contains(&SourceType::JavaScript))
              .then_some(candidate)
            })
            .max_by_key(|candidate| candidate_priority(candidate.as_ref()))
            .or(Some(target))
        }
      })
      .expect("should have css from module");

    if !from
      .source_types(module_graph)
      .contains(&SourceType::JavaScript)
    {
      // Only a static fallback needs the target's CSS value. Runtime module
      // references must not recursively expand an unused representation.
      if css_value.is_none() {
        let export = find_export(from.as_ref(), ident).expect("should have CSS export");
        *css_value = self
          .visit_imported_css_export(
            walker,
            from.as_ref(),
            export,
            CssExportRequirements {
              css: true,
              js: false,
            },
            true,
          )?
          .css;
      }
      Ok(json_stringify_str(
        &css_value
          .as_ref()
          .expect("should resolve static css export")
          .join(""),
      ))
    } else {
      let from_used_name = self.stringified_used_export_name(
        from.identifier(),
        &crate::css_exports::css_export_name(from.as_ref(), ident),
        false,
      );
      Ok(self.render_require_property_access(from.identifier(), &from_used_name))
    }
  }

  fn stringified_exports<'b>(
    &mut self,
    exports: FxIndexMap<&'b str, &'b CssIcssExportDependency>,
  ) -> (&'static str, String) {
    let module = self.module;
    let compilation = self.generate_context.compilation;
    let runtime = self.generate_context.runtime;
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(&module.identifier());
    let lookup_used_names = should_lookup_used_export_names(exports_info, exports.len());
    // Typical `  "foo": "app-style_css-foo",\n` entry is ~30–50 bytes.
    let mut stringified_exports = String::with_capacity(exports.len().saturating_mul(48));

    for (key, dependency) in exports {
      let used_name: Cow<'_, str> = if lookup_used_names {
        let export_info = exports_info.get_read_only_export_info(&Atom::from(key));
        match export_info.get_used_name(None, runtime) {
          Some(UsedNameItem::Str(name)) => Cow::Owned(name.to_string()),
          _ => Cow::Borrowed(key),
        }
      } else {
        Cow::Borrowed(key)
      };

      stringified_exports.push_str("  ");
      stringified_exports.push_str(&json_stringify_str(&used_name));
      stringified_exports.push_str(": ");
      stringified_exports.push_str(&self.render_css_export_content(dependency));

      stringified_exports.push_str(",\n");
    }

    let decl_name = "exports";
    let exports_source = concat_string!("var ", decl_name, " = {\n", stringified_exports, "};");
    (decl_name, exports_source)
  }

  fn render_exports_hmr<'b>(&mut self, decl_name: &str) -> Cow<'b, str> {
    let with_hmr = self.with_hmr;
    let accept = self.render_accept_hmr();
    let module_argument = self.module_argument();

    if with_hmr {
      Cow::Owned(format!(
        "// only invalidate when locals change
var stringified_exports = JSON.stringify({decl_name});
if ({module_argument}.hot.data && {module_argument}.hot.data.exports && {module_argument}.hot.data.exports != stringified_exports) {{
  {module_argument}.hot.invalidate();
}} else {{
  {accept}}}
{module_argument}.hot.dispose(function(data) {{ data.exports = stringified_exports; }});"
      ))
    } else {
      Cow::Borrowed("")
    }
  }

  fn render_accept_hmr(&mut self) -> String {
    let with_hmr = self.with_hmr;
    let module_argument = self.module_argument();
    if with_hmr {
      concat_string!(module_argument, ".hot.accept();\n")
    } else {
      Default::default()
    }
  }
}

impl<'g> CssModuleGraphSink<'g> for CssModuleGenerator<'_, 'g> {
  type ExportValue = CssExportValue<'g>;
  type State = ();

  fn local(
    &mut self,
    export: &'g CssIcssExportDependency,
    requirements: CssExportRequirements,
  ) -> CssExportValue<'g> {
    self.used_local_idents.insert(*export.id());
    let mut resolved = CssExportValue::default();
    if requirements.css || requirements.js {
      let text = self.replace_self_module_id_placeholder(&export.value);
      resolved.append_text(text, requirements);
    }
    resolved
  }

  fn append_literal(
    &self,
    value: &mut Self::ExportValue,
    text: &'g str,
    requirements: CssExportRequirements,
  ) {
    value.append_text(self.replace_self_module_id_placeholder(text), requirements);
  }

  fn append_reference(&self, value: &mut Self::ExportValue, reference: Self::ExportValue) {
    if let Some(parts) = reference.css {
      value.css.get_or_insert_with(Vec::new).extend(parts);
    }
    if let Some(parts) = reference.js {
      value.js.get_or_insert_with(Vec::new).extend(parts);
    }
  }

  fn append_compose(&self, value: &mut Self::ExportValue, compose: Self::ExportValue) {
    if let Some(parts) = compose.css {
      if let Some(parts) = &mut value.css {
        parts.push(Cow::Borrowed(" "));
      }
      value.css.get_or_insert_with(Vec::new).extend(parts);
    }
    if let Some(parts) = compose.js {
      if let Some(parts) = &mut value.js {
        parts.push(Cow::Owned(json_stringify_str(" ")));
      }
      value.js.get_or_insert_with(Vec::new).extend(parts);
    }
  }

  fn visit_icss_import(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    import: &'g CssIcssImportDependency,
    target: &'g dyn Module,
    requirements: CssExportRequirements,
    follow_self_imports: bool,
  ) -> Result<CssExportValue<'g>> {
    let id = *import.id();
    let target_export = find_export(target, import.import_name());
    let is_self_import = target.identifier() == self.module.identifier();
    // `exportType: "style"` targets are required at module evaluation time via
    // `render_style_imports`, so their class exports can be statically inlined
    // unless the importer skips style injection (`exportsOnly: true`).
    let can_inline_js = target_export.is_some()
      && (is_self_import
        || !self.exports_only
        || css_module_export_type(target) != Some(CssExportType::Style));
    let mut value = if let Some(target_export) = target_export {
      let nested_requirements = CssExportRequirements {
        css: requirements.css,
        js: requirements.js && can_inline_js && follow_self_imports,
      };
      if is_self_import {
        walker.visit_css_export_dependency(
          self,
          target_export,
          nested_requirements,
          follow_self_imports,
        )?
      } else if nested_requirements.css || nested_requirements.js {
        self.visit_imported_css_export(
          walker,
          target,
          target_export,
          nested_requirements,
          follow_self_imports,
        )?
      } else {
        CssExportValue::default()
      }
    } else {
      CssExportValue::default()
    };

    if requirements.js && (!can_inline_js || !follow_self_imports) {
      value.js = Some(vec![Cow::Owned(self.render_css_import_expression(
        walker,
        id,
        import.import_name(),
        &mut value.css,
      )?)]);
    }
    if !requirements.css {
      value.css = None;
    }
    Ok(value)
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CssConditionScope {
  condition: CssModuleRenderCondition,
  anonymous_layer_id: Option<u32>,
}

fn css_module_unconditional_identifier(module: &dyn Module) -> ModuleIdentifier {
  let identifier = module.identifier();
  let Some(conditions_key) = module
    .build_info()
    .css
    .as_deref()
    .and_then(|css| css_module_render_conditions_identifier(css.render_conditions()))
  else {
    return identifier;
  };
  let id = identifier.as_str();
  let (rest, layer_suffix) = if let Some(layer) = module.get_layer()
    && let Some(prefix) = id
      .strip_suffix(layer.as_str())
      .and_then(|rest| rest.strip_suffix('|'))
  {
    (prefix, &id[prefix.len()..])
  } else {
    (id, "")
  };
  let (rest, export_type_suffix) = if let Some(export_type) = css_module_export_type(module)
    && let Some(prefix) = rest
      .strip_suffix(match export_type {
        CssExportType::Link => "link",
        CssExportType::Text => "text",
        CssExportType::CssStyleSheet => "css-style-sheet",
        CssExportType::Style => "style",
      })
      .and_then(|rest| rest.strip_suffix("|css-export-type|"))
  {
    (prefix, &rest[prefix.len()..])
  } else {
    (rest, "")
  };
  let Some(base) = rest
    .strip_suffix(conditions_key.as_str())
    .and_then(|rest| rest.strip_suffix("|css-render-conditions|"))
  else {
    return identifier;
  };
  ModuleIdentifier::from(concat_string!(base, export_type_suffix, layer_suffix))
}

struct CssSourceSink<'v, 'a, 'g> {
  generator: &'v mut CssModuleGenerator<'a, 'g>,
  builder: &'v mut CssSourceBuilder,
  builders: Vec<CssSourceBuilder>,
  conditions: Vec<CssConditionScope>,
  next_anonymous_layer_id: u32,
  active_modules: Vec<ModuleIdentifier>,
  emitted: HashSet<(ModuleIdentifier, Vec<CssConditionScope>)>,
}

impl<'g> CssSourceSink<'_, '_, 'g> {
  fn new<'v, 'a>(
    generator: &'v mut CssModuleGenerator<'a, 'g>,
    builder: &'v mut CssSourceBuilder,
  ) -> CssSourceSink<'v, 'a, 'g> {
    let root_id = css_module_unconditional_identifier(generator.module);
    CssSourceSink {
      generator,
      builder,
      builders: Vec::new(),
      conditions: Vec::new(),
      next_anonymous_layer_id: 0,
      active_modules: vec![root_id],
      emitted: HashSet::default(),
    }
  }

  fn current_builder(&mut self) -> &mut CssSourceBuilder {
    self.builders.last_mut().unwrap_or(self.builder)
  }

  fn push_module_source(&mut self, module: &'g dyn Module) -> Result<()> {
    let build_info = module.build_info();
    let css_build_info = build_info
      .css
      .as_deref()
      .expect("imported CSS module should have build info");
    let mut child = self.generator.child_generator(
      module
        .build_result()
        .source
        .as_ref()
        .expect("imported CSS module should have a source")
        .clone(),
      module,
      css_build_info,
    );
    let source = child.render_css_module_source()?;
    if !source.source().is_empty() {
      let target = self.current_builder();
      if css_build_info.has_charset {
        target.set_has_charset();
      }
      target.push_css_source(source, &[], css_build_info.has_charset);
    }
    Ok(())
  }
}

impl<'g> CssModuleGraphSink<'g> for CssSourceSink<'_, '_, 'g> {
  type ExportValue = ();
  type State = (&'g dyn Module, ModuleIdentifier, bool);

  fn visit_icss_import(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    _import: &'g CssIcssImportDependency,
    module: &'g dyn Module,
    _requirements: CssExportRequirements,
    _follow_self_imports: bool,
  ) -> Result<Self::ExportValue> {
    let Some(module) = walker
      .unwrap_concatenated_module(module)
      .filter(|module| module.build_result().source.is_some())
    else {
      return Ok(());
    };
    let identifier = module.identifier();
    let canonical_id = css_module_unconditional_identifier(module);
    if walker.is_active_import(&identifier)
      || self.active_modules.contains(&canonical_id)
      || !matches!(
        css_module_export_type(module),
        Some(CssExportType::Text | CssExportType::CssStyleSheet)
      )
      || !self.emitted.insert((canonical_id, self.conditions.clone()))
    {
      return Ok(());
    }
    self.active_modules.push(canonical_id);
    let result = walker.walk_css_imports(self, module, true);
    self.active_modules.pop();
    result?;
    self.push_module_source(module)
  }

  fn enter_import(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    dependency: &'g CssImportDependency,
    module: &'g dyn Module,
    _include_import_sources: bool,
  ) -> Result<Option<Self::State>> {
    let Some(module) = walker
      .unwrap_concatenated_module(module)
      .filter(|module| module.build_result().source.is_some())
    else {
      return Ok(None);
    };
    let canonical_id = css_module_unconditional_identifier(module);
    self.active_modules.push(canonical_id);
    let condition = dependency.render_condition();
    let pushed = !condition.is_empty();
    if pushed {
      let anonymous_layer_id = (condition.layer == Some(CssLayer::Anonymous)).then(|| {
        self.next_anonymous_layer_id += 1;
        self.next_anonymous_layer_id
      });
      self.conditions.push(CssConditionScope {
        condition: condition.clone(),
        anonymous_layer_id,
      });
      self.builders.push(CssSourceBuilder::new(false));
    }
    Ok(Some((module, canonical_id, pushed)))
  }

  fn leave_import(
    &mut self,
    dependency: &'g CssImportDependency,
    _module: &'g dyn Module,
    (module, canonical_id, pushed): (&'g dyn Module, ModuleIdentifier, bool),
  ) -> Result<()> {
    self.emitted.insert((canonical_id, self.conditions.clone()));
    self.push_module_source(module)?;
    self.active_modules.pop();
    if pushed {
      self.conditions.pop();
      let sub_builder = self
        .builders
        .pop()
        .expect("pushed CssSourceBuilder should match enter_import");
      self.current_builder().push_builder(
        sub_builder,
        std::slice::from_ref(dependency.render_condition()),
      );
    }
    Ok(())
  }
}

fn prepend_code(prefix: String, code: String) -> String {
  if prefix.is_empty() {
    code
  } else {
    concat_string!(prefix, code)
  }
}

enum CssStyleImportState {
  TraverseOnly,
  StyleTag {
    style_module_id: String,
    conditions: Vec<CssModuleRenderCondition>,
    merge_anonymous_layer: bool,
  },
  MergedChild {
    pushed_builder: bool,
  },
}

struct CssStyleSink<'v, 'a, 'g> {
  generator: &'v mut CssModuleGenerator<'a, 'g>,
  embed_imports: bool,
  visited: HashSet<String>,
  visited_style_requires: IdentifierSet,
  required: IdentifierSet,
  code: String,
  require: Option<(String, &'static str, &'static str)>,
  // Non-empty while collecting an inlined anonymous `@import ... layer` subtree
  // into a single `<style>` tag so descendants stay in the same anonymous layer.
  anonymous_layer_builders: Vec<CssSourceBuilder>,
}

impl CssStyleSink<'_, '_, '_> {
  fn emit_style_require(&mut self, identifier: ModuleIdentifier, module_id: &ModuleId) {
    if !self.required.insert(identifier) {
      return;
    }
    let concatenated = self
      .generator
      .generate_context
      .concatenation_scope
      .as_ref()
      .is_some_and(|scope| {
        scope.is_module_in_scope(&identifier) && scope.is_module_concatenated(&identifier)
      });
    if !concatenated {
      let (req, left, right) = self
        .require
        .get_or_insert_with(|| self.generator.render_require_call_parts());
      self.code.push_str(req);
      self.code.push_str(left);
      self.code.push_str(&json_stringify(module_id));
      self.code.push_str(right);
      self.code.push_str(";\n");
    }
  }
}

impl<'g> CssModuleGraphSink<'g> for CssStyleSink<'_, '_, 'g> {
  type ExportValue = ();
  type State = CssStyleImportState;

  fn visit_icss_import(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    _import: &'g CssIcssImportDependency,
    module: &'g dyn Module,
    _requirements: CssExportRequirements,
    _follow_self_imports: bool,
  ) -> Result<Self::ExportValue> {
    let identifier = module.identifier();
    if walker.is_active_import(&identifier) {
      return Ok(());
    }
    if css_module_export_type(module) == Some(CssExportType::Style) {
      let compilation = self.generator.generate_context.compilation;
      if let Some(module_id) =
        ChunkGraph::get_module_id(&compilation.module_ids_artifact, identifier)
      {
        self.emit_style_require(identifier, module_id);
      }
      return Ok(());
    }
    if module.build_info().css.is_none() || !self.visited_style_requires.insert(identifier) {
      return Ok(());
    }
    let prev_embed_imports = self.embed_imports;
    self.embed_imports = false;
    let result = walker.walk_css_imports(self, module, true);
    self.embed_imports = prev_embed_imports;
    result
  }

  fn enter_import(
    &mut self,
    walker: &mut CssModuleGraphWalker<'g>,
    dependency: &'g CssImportDependency,
    module: &'g dyn Module,
    _include_import_sources: bool,
  ) -> Result<Option<Self::State>> {
    let compilation = self.generator.generate_context.compilation;
    let identifier = module.identifier();
    if !self.embed_imports {
      return Ok(
        (module.build_info().css.is_some() && self.visited_style_requires.insert(identifier))
          .then_some(CssStyleImportState::TraverseOnly),
      );
    }
    let Some(module_id) = ChunkGraph::get_module_id(&compilation.module_ids_artifact, identifier)
    else {
      return Ok(None);
    };
    if self.anonymous_layer_builders.is_empty()
      && !walker.is_css_import_inlined_style(dependency, module)
    {
      self.emit_style_require(identifier, module_id);
      return Ok(None);
    }
    if module.build_result().source.is_none() {
      // `css-import` external modules have no source or JavaScript output. Their
      // generated `@import` rule is only emitted into the chunk CSS asset, which
      // `exportType: "style"` never loads, so inject it as a style element here
      // to keep the external import in the runtime, like style-loader does.
      if let Some(external_module) = module.downcast_ref::<ExternalModule>()
        && let Some(css) = external_module.css_import_source()
        && self.visited.insert(identifier.as_str().to_string())
      {
        let css = json_stringify_str(&css);
        self.code.push_str(
          &self
            .generator
            .render_inject_style_call(json_stringify_str(module_id.as_str()), &css),
        );
      }
      return Ok(None);
    }
    if !self.anonymous_layer_builders.is_empty() {
      let pushed_builder = !dependency.render_condition().is_empty();
      if pushed_builder {
        self
          .anonymous_layer_builders
          .push(CssSourceBuilder::new(false));
      }
      return Ok(Some(CssStyleImportState::MergedChild { pushed_builder }));
    }
    let conditions: Vec<_> = dependency.render_conditions().cloned().collect();
    let conditions_key = css_module_render_conditions_identifier(&conditions).unwrap_or_default();
    let identifier = identifier.as_str();
    let key = concat_string!(identifier, "|", conditions_key);
    if !self.visited.insert(key) {
      return Ok(None);
    }
    let module_id = module_id.as_str();
    let style_module_id = if conditions_key.is_empty() {
      module_id.to_string()
    } else {
      concat_string!(module_id, "|", conditions_key)
    };
    let merge_anonymous_layer = dependency.render_condition().layer == Some(CssLayer::Anonymous);
    if merge_anonymous_layer {
      self
        .anonymous_layer_builders
        .push(CssSourceBuilder::new(false));
    }
    Ok(Some(CssStyleImportState::StyleTag {
      style_module_id,
      conditions,
      merge_anonymous_layer,
    }))
  }

  fn leave_import(
    &mut self,
    dependency: &'g CssImportDependency,
    module: &'g dyn Module,
    state: Self::State,
  ) -> Result<()> {
    if matches!(state, CssStyleImportState::TraverseOnly) {
      return Ok(());
    }
    let build_info = module.build_info();
    let css_build_info = build_info
      .css
      .as_deref()
      .expect("imported CSS module should have build info");
    let mut child = self.generator.child_generator(
      module
        .build_result()
        .source
        .as_ref()
        .expect("imported CSS module should have a source")
        .clone(),
      module,
      css_build_info,
    );
    let source = child.render_css_module_source()?;
    match state {
      CssStyleImportState::TraverseOnly => unreachable!(),
      CssStyleImportState::MergedChild { pushed_builder } => {
        if !source.source().is_empty() {
          let target = self
            .anonymous_layer_builders
            .last_mut()
            .expect("anonymous layer builder should be active");
          if css_build_info.has_charset {
            target.set_has_charset();
          }
          target.push_css_source(source, &[], css_build_info.has_charset);
        }
        if pushed_builder {
          let sub_builder = self
            .anonymous_layer_builders
            .pop()
            .expect("pushed CssSourceBuilder should match enter_import");
          self
            .anonymous_layer_builders
            .last_mut()
            .expect("outer anonymous layer builder should be active")
            .push_builder(
              sub_builder,
              std::slice::from_ref(dependency.render_condition()),
            );
        }
      }
      CssStyleImportState::StyleTag {
        style_module_id,
        conditions,
        merge_anonymous_layer,
      } => {
        let css = if merge_anonymous_layer {
          let mut sub_builder = self
            .anonymous_layer_builders
            .pop()
            .expect("anonymous layer builder should match enter_import");
          if !source.source().is_empty() {
            if css_build_info.has_charset {
              sub_builder.set_has_charset();
            }
            sub_builder.push_css_source(source, &[], css_build_info.has_charset);
          }
          let mut builder = CssSourceBuilder::new(false);
          builder.push_builder(sub_builder, &conditions);
          child.css_builder_expr(builder)
        } else {
          child.css_text_expr(source, &conditions)
        };
        self.code.push_str(
          &self
            .generator
            .render_inject_style_call(json_stringify_str(&style_module_id), &css),
        );
      }
    }
    Ok(())
  }
}
