use std::{borrow::Cow, hash::Hash, sync::Arc};

use atomic_refcell::AtomicRefCell;
use rspack_collections::IdentifierMap;
use rspack_core::{
  Dependency, DependencyCodeGeneration, DependencyId, DependencyTemplate, ExportsType,
  ExternalModule, FakeNamespaceObjectMode, ModuleGraph, ModuleIdentifier, ModuleReferenceOptions,
  RuntimeGlobals, TemplateContext, TemplateReplaceSource, get_exports_type_with_strict,
  property_access,
};
use rspack_hash::RspackHasher;
use rspack_intern::Atom;
use rspack_plugin_javascript::dependency::{DynamicImportSpecifierDependency, ImportDependency};
use rspack_plugin_rslib::dyn_import_external::render_dyn_import_external_module;

use crate::EsmLibraryPlugin;

fn then_expr(
  code_generatable_context: &mut TemplateContext,
  dep_id: &DependencyId,
  request: &str,
) -> String {
  let TemplateContext {
    compilation,
    module,
    runtime_template,
    ..
  } = code_generatable_context;
  let module_graph = compilation.get_module_graph();
  let Some(target_module) = module_graph.get_module_by_dependency_id(dep_id) else {
    return runtime_template.missing_module_promise(request);
  };

  let exports_type = target_module.get_exports_type(
    module_graph,
    &compilation.module_graph_cache_artifact,
    &compilation.exports_info_artifact,
    module.get_strict_esm_module(),
  );
  let module_id_expr = runtime_template.module_id(compilation, dep_id, request, false);

  let mut fake_type = FakeNamespaceObjectMode::PROMISE_LIKE;
  let mut appending;

  match exports_type {
    ExportsType::Namespace => {
      appending = format!(
        ".then({})",
        runtime_template.deferred_call(&RuntimeGlobals::REQUIRE, &module_id_expr),
      );
    }
    _ => {
      if matches!(exports_type, ExportsType::Dynamic) {
        fake_type |= FakeNamespaceObjectMode::RETURN_VALUE;
      }
      if matches!(
        exports_type,
        ExportsType::DefaultWithNamed | ExportsType::Dynamic
      ) {
        fake_type |= FakeNamespaceObjectMode::MERGE_PROPERTIES;
      }
      if ModuleGraph::is_async(
        &compilation.async_modules_artifact,
        &target_module.identifier(),
      ) {
        appending = format!(
          ".then({})",
          runtime_template.deferred_call(&RuntimeGlobals::REQUIRE, &module_id_expr),
        );
        appending.push_str(
          format!(
            r#".then(function(m){{
 return {}(m, {fake_type})
}})"#,
            runtime_template.render_runtime_globals(&RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT)
          )
          .as_str(),
        );
      } else {
        fake_type |= FakeNamespaceObjectMode::MODULE_ID;
        appending = format!(
          ".then({})",
          runtime_template.deferred_call(
            &RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT,
            &format!("{module_id_expr}, {fake_type}"),
          )
        );
      }
    }
  }
  appending
}

fn get_fake_namespace_object_mode(
  code_generatable_context: &TemplateContext,
  dep_id: &DependencyId,
) -> FakeNamespaceObjectMode {
  let exports_type = get_exports_type_with_strict(
    code_generatable_context.compilation.get_module_graph(),
    &code_generatable_context
      .compilation
      .module_graph_cache_artifact,
    &code_generatable_context.compilation.exports_info_artifact,
    dep_id,
    code_generatable_context.module.get_strict_esm_module(),
  );
  let mut fake_type = FakeNamespaceObjectMode::PROMISE_LIKE;
  if matches!(exports_type, ExportsType::Dynamic) {
    fake_type |= FakeNamespaceObjectMode::RETURN_VALUE;
  }
  if matches!(
    exports_type,
    ExportsType::DefaultWithNamed | ExportsType::Dynamic
  ) {
    fake_type |= FakeNamespaceObjectMode::MERGE_PROPERTIES;
  }
  fake_type
}

fn render_lazy_require_external_import(
  create_fake_namespace_object: &str,
  request_expr: &str,
  properties: &str,
  fake_type: FakeNamespaceObjectMode,
) -> String {
  format!(
    "Promise.resolve().then(function() {{ return {create_fake_namespace_object}(require({request_expr}){properties}, {fake_type}) }})"
  )
}

fn render_lazy_create_require_external_import(
  code_generatable_context: &TemplateContext,
  create_fake_namespace_object: &str,
  request_expr: &str,
  properties: &str,
  fake_type: FakeNamespaceObjectMode,
) -> String {
  let need_prefix = code_generatable_context
    .compilation
    .options
    .output
    .environment
    .supports_node_prefix_for_core_modules();
  let import_meta_name = &code_generatable_context
    .compilation
    .options
    .output
    .import_meta_name;
  let module_request =
    rspack_util::json_stringify_str(if need_prefix { "node:module" } else { "module" });

  format!(
    "import({module_request}).then(function(module) {{ return {create_fake_namespace_object}(module.createRequire({import_meta_name}.url)({request_expr}){properties}, {fake_type}) }})"
  )
}

fn render_lazy_commonjs_external_import(
  code_generatable_context: &mut TemplateContext,
  external_module: &ExternalModule,
  fake_type: FakeNamespaceObjectMode,
) -> Option<String> {
  let request = external_module.get_request();
  let request_expr = rspack_util::json_stringify_str(request.primary());
  let properties = property_access(request.iter(), 1);
  let create_fake_namespace_object = code_generatable_context
    .runtime_template
    .render_runtime_globals(&RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT);

  match external_module.resolve_external_type() {
    "commonjs" | "commonjs2" | "commonjs-module" | "commonjs-static" | "node-commonjs" => {
      if code_generatable_context.compilation.options.output.module {
        Some(render_lazy_create_require_external_import(
          code_generatable_context,
          &create_fake_namespace_object,
          &request_expr,
          &properties,
          fake_type,
        ))
      } else {
        Some(render_lazy_require_external_import(
          &create_fake_namespace_object,
          &request_expr,
          &properties,
          fake_type,
        ))
      }
    }
    _ => None,
  }
}

#[derive(Debug)]
pub struct DynamicImportDependencyTemplate {
  /// module_id → namespace export name in the chunk.
  /// For modules whose exports were renamed in a multi-module chunk,
  /// the import needs `.then(m => m.<ns_name>)` to get the correct namespace.
  /// Assigned during chunk optimization and read during code generation.
  pub dyn_import_ns_map: Arc<AtomicRefCell<IdentifierMap<Atom>>>,
}

enum ImportNamespace {
  Runtime,
  Concatenated,
  ChunkExport(Atom),
  Native,
}

impl DynamicImportDependencyTemplate {
  fn namespace(
    &self,
    context: &TemplateContext,
    target: ModuleIdentifier,
    same_chunk: bool,
  ) -> ImportNamespace {
    if !context
      .concatenation_scope
      .as_ref()
      .is_some_and(|scope| scope.is_module_concatenated(&target))
    {
      return ImportNamespace::Runtime;
    }
    if same_chunk {
      return ImportNamespace::Concatenated;
    }
    self
      .dyn_import_ns_map
      .borrow()
      .get(&target)
      .cloned()
      .map_or(ImportNamespace::Native, ImportNamespace::ChunkExport)
  }

  /// Renders the dynamic-import promise expression for the resolved target.
  ///
  /// Returns `None` when the branch has already written the replacement into
  /// `source` itself (a phase-aware external `import`/`module`, which manages
  /// its own callee). Otherwise returns the promise expression, which the
  /// caller finalizes with a single `source.replace` and the shared
  /// source-phase unwrap.
  fn render_import_expr(
    &self,
    import_dep: &ImportDependency,
    source: &mut rspack_core::TemplateReplaceSource,
    code_generatable_context: &mut rspack_core::TemplateContext,
  ) -> Option<String> {
    let dep = import_dep as &dyn Dependency;
    let dep_id = dep.id();
    let module_graph = code_generatable_context.compilation.get_module_graph();
    let request = dep
      .as_module_dependency()
      .expect("should be module dep")
      .request();

    let Some(ref_module) = module_graph.get_module_by_dependency_id(dep_id) else {
      return Some(
        code_generatable_context
          .runtime_template
          .missing_module_promise(request),
      );
    };

    if let Some(external_module) = ref_module.as_external_module()
      && matches!(external_module.resolve_external_type(), "import" | "module")
    {
      // `render_dyn_import_external_module` is phase-aware (it emits
      // `import.source(...)` / `import.defer(...)` for the matching phase), so
      // let it own the replacement and skip the shared unwrap.
      render_dyn_import_external_module(import_dep, external_module, source);
      return None;
    }
    if let Some(external_module) = ref_module.as_external_module() {
      let fake_type = get_fake_namespace_object_mode(code_generatable_context, dep_id);
      if let Some(external_import) =
        render_lazy_commonjs_external_import(code_generatable_context, external_module, fake_type)
      {
        return Some(external_import);
      }
    }

    let ref_chunk_ukey = match EsmLibraryPlugin::get_module_chunk(
      ref_module.identifier(),
      code_generatable_context.compilation,
    ) {
      Ok(c) => c,
      Err(e) => {
        tracing::warn!(error = %e, "failed to resolve module chunk for dynamic import target");
        return Some(
          code_generatable_context
            .runtime_template
            .missing_module_promise(request),
        );
      }
    };

    let orig_chunk = match EsmLibraryPlugin::get_module_chunk(
      *module_graph
        .get_parent_module(dep_id)
        .expect("should have parent module for import dep"),
      code_generatable_context.compilation,
    ) {
      Ok(c) => c,
      Err(e) => {
        tracing::warn!(error = %e, "failed to resolve module chunk for dynamic import source");
        return Some(
          code_generatable_context
            .runtime_template
            .missing_module_promise(request),
        );
      }
    };

    /*
    For:
    const { a, b } = await import('./refModule');
    const unknownImports = await import('./refModule');

    1. if refModule is in the same chunk
      a. if refModule is scope hoisted
        const { a, b } = await Promise.resolve().then(() => ({ a: __MODULE_REF_A, b: __MODULE_REF_B }));
      b. if refModule is not scope hoisted
        const { a, b } = await Promise.resolve().then(() => __rspack_require(./refModule));

    2. if refModule is in other chunks
      a. if refModule is scope hoisted and exports NOT renamed
        const { a, b } = await import('./ref-chunk');
      b. if refModule is scope hoisted and exports renamed (or namespace access)
        const { a, b } = await import('./ref-chunk').then(m => m.__ns_name);
      c. if refModule is not scope hoisted
        const { a, b } = await import('./ref-chunk').then(() => __rspack_require(./refModule));
    */
    let already_in_chunk = ref_chunk_ukey == orig_chunk;
    let ref_chunk = code_generatable_context
      .compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&ref_chunk_ukey);
    let import_promise = if already_in_chunk {
      Cow::Borrowed("Promise.resolve()")
    } else {
      Cow::Owned(format!(
        "import(\"__RSPACK_ESM_CHUNK_{}\")",
        ref_chunk.expect_id().as_str()
      ))
    };

    let target = ref_module.identifier();
    Some(
      match self.namespace(code_generatable_context, target, already_in_chunk) {
        ImportNamespace::Runtime => format!(
          "{import_promise}{}",
          then_expr(code_generatable_context, dep_id, request)
        ),
        ImportNamespace::Concatenated => {
          let ns_ref = code_generatable_context
            .concatenation_scope
            .as_mut()
            .expect("Concatenated import should have a concatenation scope")
            .create_module_reference(
              &target,
              ModuleReferenceOptions {
                ids: vec![],
                call: false,
                direct_import: true,
                deferred_import: false,
                asi_safe: Some(true),
                ..Default::default()
              },
            );
          format!("Promise.resolve({ns_ref})")
        }
        ImportNamespace::ChunkExport(name) => format!("{import_promise}.then(m => m.{name})"),
        ImportNamespace::Native => import_promise.into_owned(),
      },
    )
  }
}

impl DependencyTemplate for DynamicImportDependencyTemplate {
  fn update_hash(
    &self,
    dep: &dyn rspack_core::DependencyCodeGeneration,
    hasher: &mut RspackHasher,
    compilation: &rspack_core::Compilation,
  ) {
    let import_dep = dep
      .as_any()
      .downcast_ref::<ImportDependency>()
      .expect("ImportDependencyTemplate can only be applied to ImportDependency");
    let module_graph = compilation.get_module_graph();
    let ns_map = self.dyn_import_ns_map.borrow();
    // Other modules in the target's chunk can change whether we need a namespace wrapper.
    module_graph
      .module_identifier_by_dependency_id(import_dep.id())
      .and_then(|target| ns_map.get(target))
      .hash(hasher);
  }

  fn render(
    &self,
    dep: &dyn rspack_core::DependencyCodeGeneration,
    source: &mut rspack_core::TemplateReplaceSource,
    code_generatable_context: &mut rspack_core::TemplateContext,
  ) {
    let import_dep = dep
      .as_any()
      .downcast_ref::<ImportDependency>()
      .expect("ImportDependencyTemplate can only be applied to ImportDependency");

    let Some(mut content) = self.render_import_expr(import_dep, source, code_generatable_context)
    else {
      // The branch already wrote its replacement into `source`.
      return;
    };

    // Source-phase imports (e.g. `import.source('./add.wasm')`) resolve to the
    // module value itself — for WebAssembly that is a `WebAssembly.Module`,
    // exposed as the namespace `default`. Unwrap it here so callers receive the
    // value rather than the namespace object, matching the standard
    // dynamic-import template (`ImportDependencyTemplate` in rspack_plugin_javascript).
    if import_dep.get_phase().is_source() {
      content = format!(
        "{content}.then({})",
        code_generatable_context
          .runtime_template
          .returning_function("m[\"default\"]", "m")
      );
    }

    source.replace(import_dep.range.start, import_dep.range.end, content, None);
  }
}

#[derive(Debug)]
pub(crate) struct ModernModuleImportSpecifierTemplate {
  pub import_template: Arc<DynamicImportDependencyTemplate>,
}

impl DependencyTemplate for ModernModuleImportSpecifierTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<DynamicImportSpecifierDependency>()
      .expect("DynamicImportSpecifierDependency expected");
    let compilation = context.compilation;
    let Some((target, range, name)) = dep.replacement(compilation, context.runtime) else {
      return;
    };
    let Some(issuer) = dep
      .import_id()
      .and_then(|id| compilation.get_module_graph().get_parent_module(id))
    else {
      return;
    };
    let (Ok(issuer_chunk), Ok(target_chunk)) = (
      EsmLibraryPlugin::get_module_chunk(*issuer, compilation),
      EsmLibraryPlugin::get_module_chunk(target, compilation),
    ) else {
      return;
    };
    // The native chunk namespace exposes its original export names.
    if !matches!(
      self
        .import_template
        .namespace(context, target, issuer_chunk == target_chunk),
      ImportNamespace::Native
    ) {
      source.replace(range.start, range.end, name.to_string(), None);
    }
  }
}
