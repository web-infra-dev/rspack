use std::{borrow::Cow, sync::Arc};

use async_trait::async_trait;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_collections::Identifier;
use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, BoxModule, BuildContext, BuildInfo, BuildMeta,
  BuildMetaExportsType, ChunkGroupOptions, CodeGenerationDataItem, CodeGenerationResultBuilder,
  CodeGenerationRuntimeRequirementsWrite, Compilation, Context, DependenciesBlock,
  DependenciesBlockData, Dependency, DependencyType, ExportsArgument, FactoryMetaStore,
  GroupOptions, LibIdentOptions, Module, ModuleBuildResult, ModuleBuildResultState,
  ModuleCodeGenerationContext, ModuleCodeTemplate, ModuleDependency, ModuleGraph, ModuleIdentifier,
  ModuleType, NeedBuildContext, RuntimeGlobals, RuntimeGlobalsRenderMode, RuntimeSpec, SourceType,
  StaticExportsDependency, StaticExportsSpec, impl_module_state, module_update_hash,
  rspack_sources::{RawStringSource, SourceExt},
  runtime_mode::RuntimeMode,
};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHashDigest, RspackHasher};
use rspack_util::json_stringify_str;

use super::{
  container_exposed_dependency::ContainerExposedDependency, container_plugin::EnhancedExposeOptions,
};
use crate::{
  ShareScope, SharedIdentity, contextify_request, push_identifier_component, shared_identity_key,
  utils::{json_stringify, module_identifier_namespace, module_require_scope_name},
};

#[derive(Debug, serde::Serialize)]
struct RelativeExposeOptions<'a> {
  name: &'a Option<String>,
  import: Vec<Cow<'a, str>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  layer: &'a Option<rspack_core::ModuleLayer>,
}

#[derive(Debug)]
pub struct ContainerEntryModule {
  identifier: ModuleIdentifier,
  lib_ident: String,
  exposes: Vec<(String, EnhancedExposeOptions)>,
  share_scope: ShareScope,
  factory_meta: FactoryMetaStore,
  build_result: ModuleBuildResultState,
  enhanced: bool,
  request: Option<String>,
  version: Option<String>,
  shared_share_key: Option<String>,
  shared_layer: Option<String>,
  dependency_type: DependencyType,
  name: String,
}

impl ContainerEntryModule {
  fn format_container_entry_identifier<
    K: serde::Serialize + std::fmt::Debug,
    V: serde::Serialize + std::fmt::Debug,
  >(
    share_scope: &ShareScope,
    exposes: &[(K, V)],
  ) -> String {
    format!(
      "container entry {} {}",
      share_scope.identifier_fragment(),
      // Same `[[key, options]]` payload as webpack's ContainerEntryModule,
      // which external manifest readers parse; `EnhancedExposeOptions::layer` is
      // serialized only when present.
      json_stringify(exposes),
    )
  }

  fn format_share_container_entry_identifier(
    name: &str,
    request: &str,
    identity_key: &str,
    version: &str,
  ) -> String {
    let mut identifier = String::from("share container entry ");
    push_identifier_component(&mut identifier, name);
    push_identifier_component(&mut identifier, request);
    push_identifier_component(&mut identifier, identity_key);
    push_identifier_component(&mut identifier, version);
    identifier
  }

  pub fn new(
    name: String,
    exposes: Vec<(String, EnhancedExposeOptions)>,
    share_scope: ShareScope,
    enhanced: bool,
    runtime_mode: RuntimeMode,
  ) -> Self {
    let namespace = module_identifier_namespace(runtime_mode);
    let lib_ident = format!("{namespace}/container/entry/{name}");
    Self {
      identifier: ModuleIdentifier::from(Self::format_container_entry_identifier(
        &share_scope,
        &exposes,
      )),
      lib_ident,
      exposes,
      share_scope,
      factory_meta: Default::default(),
      build_result: Self::initial_build_result(),
      enhanced,
      request: None,
      version: None,
      shared_share_key: None,
      shared_layer: None,
      dependency_type: DependencyType::ContainerEntry,
      name,
    }
  }

  pub(crate) fn new_share_container_entry(
    name: String,
    request: String,
    version: &str,
    share_scope: ShareScope,
    share_key: String,
    layer: Option<String>,
    runtime_mode: RuntimeMode,
  ) -> Self {
    let namespace = module_identifier_namespace(runtime_mode);
    let identity_key = shared_identity_key(&share_scope, &share_key, layer.as_deref());
    let lib_ident = format!("{namespace}/share/container/{identity_key}");
    let identifier =
      Self::format_share_container_entry_identifier(&name, &request, &identity_key, version);
    Self {
      identifier: ModuleIdentifier::from(identifier.as_str()),
      lib_ident,
      exposes: vec![],
      share_scope,
      factory_meta: Default::default(),
      build_result: Self::initial_build_result(),
      enhanced: false,
      request: Some(request),
      version: Some(version.to_string()),
      shared_share_key: Some(share_key),
      shared_layer: layer,
      dependency_type: DependencyType::ShareContainerEntry,
      name,
    }
  }

  fn initial_build_result() -> ModuleBuildResultState {
    ModuleBuildResultState::new(ModuleBuildResult {
      build_info: BuildInfo {
        strict: true,
        top_level_declarations: Some(Default::default()),
        ..Default::default()
      },
      build_meta: BuildMeta::default().with_exports_type(BuildMetaExportsType::Namespace),
      ..Default::default()
    })
  }

  pub fn exposes(&self) -> &[(String, EnhancedExposeOptions)] {
    &self.exposes
  }

  pub fn name(&self) -> &str {
    &self.name
  }

  pub(crate) fn shared_identity(&self) -> Option<SharedIdentity> {
    self.shared_share_key.as_deref().map(|share_key| {
      SharedIdentity::new(&self.share_scope, share_key, self.shared_layer.as_deref())
    })
  }
}

#[async_trait]
impl Module for ContainerEntryModule {
  impl_module_state!();

  fn identifier(&self) -> Identifier {
    self.identifier
  }

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    42.0
  }

  fn module_type(&self) -> &ModuleType {
    if self.dependency_type == DependencyType::ShareContainerEntry {
      &ModuleType::ShareContainerShared
    } else {
      &ModuleType::JsDynamic
    }
  }

  fn get_layer(&self) -> Option<&rspack_core::ModuleLayer> {
    self.shared_layer.as_ref()
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::JavaScript, SourceType::Expose]
  }

  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
    if self.dependency_type == DependencyType::ShareContainerEntry {
      "share container entry".into()
    } else {
      "container entry".into()
    }
  }

  fn relative_identifier(&self, context: &str) -> Cow<'_, str> {
    if context.is_empty() {
      return Cow::Borrowed(self.identifier.as_str());
    }
    if self.dependency_type == DependencyType::ShareContainerEntry {
      let request = self
        .request
        .as_deref()
        .map_or(Cow::Borrowed(""), |r| contextify_request(context, r));
      let share_key = self
        .shared_share_key
        .as_deref()
        .map_or(Cow::Borrowed(""), |k| contextify_request(context, k));
      if matches!(request, Cow::Borrowed(_)) && matches!(share_key, Cow::Borrowed(_)) {
        return Cow::Borrowed(self.identifier.as_str());
      }
      let identity_key = shared_identity_key(
        &self.share_scope,
        share_key.as_ref(),
        self.shared_layer.as_deref(),
      );
      return Cow::Owned(Self::format_share_container_entry_identifier(
        &self.name,
        request.as_ref(),
        &identity_key,
        self.version.as_deref().unwrap_or_default(),
      ));
    }

    let has_absolute = self.exposes.iter().any(|(_, opts)| {
      opts
        .import
        .iter()
        .any(|req| matches!(contextify_request(context, req), Cow::Owned(_)))
    });
    if !has_absolute {
      return Cow::Borrowed(self.identifier.as_str());
    }
    let relative_exposes: Vec<(&str, RelativeExposeOptions<'_>)> = self
      .exposes
      .iter()
      .map(|(name, opts)| {
        (
          name.as_str(),
          RelativeExposeOptions {
            name: &opts.name,
            import: opts
              .import
              .iter()
              .map(|req| contextify_request(context, req))
              .collect(),
            layer: &opts.layer,
          },
        )
      })
      .collect();
    Cow::Owned(Self::format_container_entry_identifier(
      &self.share_scope,
      &relative_exposes,
    ))
  }

  fn push_relative_identifier(&self, context: &str, out: &mut String) {
    out.push_str(&self.relative_identifier(context));
  }

  fn lib_ident(&self, options: LibIdentOptions) -> Option<Cow<'_, str>> {
    if self.dependency_type == DependencyType::ShareContainerEntry
      && let Some(share_key) = self.shared_share_key.as_deref()
      && let Cow::Owned(relative_share_key) = contextify_request(options.context, share_key)
    {
      let namespace = self
        .lib_ident
        .split_once('/')
        .map_or("webpack", |(ns, _)| ns);
      let identity_key = shared_identity_key(
        &self.share_scope,
        &relative_share_key,
        self.shared_layer.as_deref(),
      );
      return Some(format!("{namespace}/share/container/{identity_key}").into());
    }
    Some(self.lib_ident.as_str().into())
  }

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(context.force_build)
  }

  async fn build(
    mut self: Box<Self>,
    _build_context: Arc<BuildContext>,
    _: Option<&Compilation>,
  ) -> Result<BoxModule> {
    let mut blocks = vec![];
    let mut dependencies: Vec<BoxDependency> = vec![];

    if self.dependency_type == DependencyType::ShareContainerEntry {
      // Shared Container logic
      dependencies.push(BoxDependency::new(StaticExportsDependency::new(
        StaticExportsSpec::Array(vec!["get".into(), "init".into()]),
        false,
      )));
      if let Some(request) = &self.request {
        let dep = ContainerExposedDependency::new_shared_fallback(request.clone());
        dependencies.push(BoxDependency::new(dep));
      }
    } else {
      // Container logic
      for (name, options) in &self.exposes {
        let mut block = AsyncDependenciesBlock::new(
          self.identifier,
          None,
          Some(name),
          options
            .import
            .iter()
            .map(|request| {
              BoxDependency::new(ContainerExposedDependency::new(
                name.clone(),
                request.clone(),
                options.layer.clone(),
              ))
            })
            .collect(),
          None,
        );
        block.set_group_options(GroupOptions::ChunkGroup(
          ChunkGroupOptions::default().name_optional(options.name.clone()),
        ));
        blocks.push(Box::new(block));
      }
      dependencies.push(BoxDependency::new(StaticExportsDependency::new(
        StaticExportsSpec::Array(vec!["get".into(), "init".into()]),
        false,
      )));
    }

    // I need `name` for SharedContainer logic.
    // I will add `name` field to struct.

    self.build_result.get_mut().dependencies_block =
      DependenciesBlockData::new(dependencies, blocks);
    Ok(BoxModule::new(self))
  }

  // #[tracing::instrument("ContainerEntryModule::code_generation", skip_all, fields(identifier = ?self.identifier()))]
  async fn code_generation(
    &self,
    code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    let ModuleCodeGenerationContext {
      compilation,
      runtime_template,
      ..
    } = code_generation_context;

    let mut code_generation_result = CodeGenerationResultBuilder::default();
    let require_name = module_require_scope_name(compilation, runtime_template);
    let runtime_argument = require_name.clone();

    if self.dependency_type == DependencyType::ShareContainerEntry {
      let mut factory = String::new();
      for dependency in self.get_dependencies() {
        if let Some(dependency) = dependency
          .as_any()
          .downcast_ref::<ContainerExposedDependency>()
          && *dependency.dependency_type() == DependencyType::ShareContainerFallback
        {
          let request: &str = dependency.user_request();
          let module_expr =
            runtime_template.module_raw(compilation, dependency.id(), request, false);
          factory = runtime_template.returning_function(&module_expr, "");
        }
      }

      let federation_global = format!("{require_name}.federation");

      // Generate installInitialConsumes function using returning_function
      let install_initial_consumes_call = format!(
        r#"localBundlerRuntime.installInitialConsumes({{
            installedModules: localInstalledModules, 
            initialConsumes: {require_name}.consumesLoadingData.initialConsumes, 
            moduleToHandlerMapping: {require_name}.federation.consumesLoadingModuleToHandlerMapping || {{}}, 
            webpackRequire: {runtime_argument}, 
            asyncLoad: true 
          }})"#,
      );
      let install_initial_consumes_fn =
        runtime_template.returning_function(&install_initial_consumes_call, "");

      // Create initShareContainer function using basic_function, supporting multi-statement body
      let init_body = format!(
        r#"
        var installedModules = {{}};
        {federation_global}.instance = mfInstance;
        {federation_global}.bundlerRuntime = bundlerRuntime;
        
        // Save parameters to local variables to avoid closure issues
        var localBundlerRuntime = bundlerRuntime;
        var localInstalledModules = installedModules;
        
        if(!{require_name}.consumesLoadingData){{return; }}
        {federation_global}.installInitialConsumes = {install_initial_consumes_fn};
        
        return {federation_global}.installInitialConsumes();
      "#,
      );
      let init_share_container_fn =
        runtime_template.basic_function("mfInstance, bundlerRuntime", &init_body);

      // Generate the final source string
      let source = format!(
        r#"
          {require_name}.federation = {{ instance: undefined,bundlerRuntime: undefined }}
          var factory = ()=>{factory};
          var initShareContainer = {init_share_container_fn};
    {runtime}({exports}, {{ 
        get: function() {{ return factory;}},
        init: function() {{ return initShareContainer;}}
    }});
    "#,
        require_name = require_name,
        runtime = runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS),
        exports = runtime_template.render_exports_argument(ExportsArgument::Exports),
        factory = factory,
        init_share_container_fn = init_share_container_fn
      );

      // Update the code generation result with the generated source
      code_generation_result.add(
        SourceType::JavaScript,
        RawStringSource::from(source).boxed(),
      );
      code_generation_result.add(SourceType::Expose, RawStringSource::from_static("").boxed());
      return Ok(code_generation_result);
    }

    // Normal Container Logic
    runtime_template
      .runtime_requirements_mut()
      .insert(RuntimeGlobals::CURRENT_REMOTE_GET_SCOPE);

    let module_map = ExposeModuleMap::new(compilation, self, runtime_template);
    let mut module_map_runtime_requirements = *runtime_template.runtime_requirements();
    module_map_runtime_requirements.remove(RuntimeGlobals::CURRENT_REMOTE_GET_SCOPE);
    let module_map_str = module_map.render(runtime_template);
    let source = if self.enhanced {
      let define_property_getters =
        runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS);
      let get_container = format!("{require_name}.getContainer");
      let init_container = format!("{require_name}.initContainer");

      format!(
        r#"
{}({}, {{
	get: {},
	init: {}
}});"#,
        define_property_getters,
        runtime_template.render_exports_argument(ExportsArgument::Exports),
        runtime_template.returning_function(&get_container, ""),
        runtime_template.returning_function(&init_container, ""),
      )
    } else {
      let current_remote_get_scope =
        runtime_template.render_runtime_globals(&RuntimeGlobals::CURRENT_REMOTE_GET_SCOPE);
      let current_remote_get_scope_setter =
        (runtime_template.render_mode() == RuntimeGlobalsRenderMode::RspackExport).then(|| {
          RuntimeGlobals::CURRENT_REMOTE_GET_SCOPE
            .to_rspack_export_setter_name()
            .expect("current remote get scope should have an export setter")
        });
      let render_current_remote_get_scope_assignment = |value: &str| {
        if let Some(setter) = &current_remote_get_scope_setter {
          format!("{setter}({value});")
        } else {
          format!("{current_remote_get_scope} = {value};")
        }
      };
      format!(
        r#"
var moduleMap = {module_map_str};
var get = function(module, getScope) {{
  {set_current_remote_get_scope}
  getScope = (
    {has_own_property}(moduleMap, module)
      ? moduleMap[module]()
      : Promise.resolve().then({get_scope_reject})
  );
  {clear_current_remote_get_scope}
  return getScope;
}}
var init = function(shareScope, initScope) {{
  if (!{share_scope_map}) return;
  var name = {share_scope};
  var oldScope = {share_scope_map}[name];
  if(oldScope && oldScope !== shareScope) throw new Error("Container initialization failed as it has already been initialized with a different share scope");
  {share_scope_map}[name] = shareScope;
  return {initialize_sharing}(name, initScope);
}}
{define_property_getters}({exports}, {{
	get: {export_get},
	init: {export_init}
}});"#,
        exports = runtime_template.render_exports_argument(ExportsArgument::Exports),
        set_current_remote_get_scope = render_current_remote_get_scope_assignment("getScope"),
        clear_current_remote_get_scope = render_current_remote_get_scope_assignment("undefined"),
        has_own_property =
          runtime_template.render_runtime_globals(&RuntimeGlobals::HAS_OWN_PROPERTY),
        share_scope_map = runtime_template.render_runtime_globals(&RuntimeGlobals::SHARE_SCOPE_MAP),
        share_scope = json_stringify_str(match &self.share_scope {
          ShareScope::Single(s) => s.as_str(),
          ShareScope::Multiple(_) => {
            panic!("ContainerEntryModule: enhanced=false only supports string share scope")
          }
        }),
        initialize_sharing =
          runtime_template.render_runtime_globals(&RuntimeGlobals::INITIALIZE_SHARING),
        define_property_getters =
          runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS),
        get_scope_reject = runtime_template.basic_function(
          "",
          r#"throw new Error('Module "' + module + '" does not exist in container.');"#
        ),
        export_get = runtime_template.returning_function("get", ""),
        export_init = runtime_template.returning_function("init", ""),
      )
    };
    code_generation_result.add(
      SourceType::JavaScript,
      RawStringSource::from(source).boxed(),
    );
    code_generation_result.add(SourceType::Expose, RawStringSource::from_static("").boxed());
    if !self.enhanced {
      code_generation_result
        .data_mut()
        .insert(CodeGenerationRuntimeRequirementsWrite {
          runtime_requirements: RuntimeGlobals::CURRENT_REMOTE_GET_SCOPE,
        });
    }
    if self.enhanced {
      code_generation_result
        .data_mut()
        .insert(CodeGenerationDataExpose {
          module_map,
          module_map_runtime_requirements,
          share_scope: self.share_scope.clone(),
        });
    }
    Ok(code_generation_result)
  }

  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    module_update_hash(self, &mut hasher, compilation, runtime);
    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }
}

impl_empty_diagnosable_trait!(ContainerEntryModule);

#[cacheable]
#[derive(Debug, Clone)]
pub struct ExposeModuleMap(Vec<(String, String)>);

impl ExposeModuleMap {
  pub fn new(
    compilation: &Compilation,
    container_entry_module: &ContainerEntryModule,
    runtime_template: &mut ModuleCodeTemplate,
  ) -> Self {
    let mut module_map = vec![];
    let module_graph = compilation.get_module_graph();
    for block_id in container_entry_module.get_blocks() {
      let block = module_graph
        .block_by_id(block_id)
        .expect("should have block");
      let modules_iter = block.get_dependencies().iter().map(|dep| {
        let dep = dep
          .downcast_ref::<ContainerExposedDependency>()
          .expect("dependencies of ContainerEntryModule should be ContainerExposedDependency");
        let name = dep.exposed_name.as_str();
        let module = module_graph.get_module_by_dependency_id(dep.id());
        let user_request = dep.user_request();
        (name, module, user_request, dep.id())
      });
      let name = modules_iter.clone().next().expect("should have item").0;
      let str = if modules_iter
        .clone()
        .any(|(_, module, _, _)| module.is_none())
      {
        runtime_template.throw_missing_module_error_block(
          &modules_iter
            .map(|(_, _, request, _)| request)
            .collect::<Vec<&str>>()
            .join(", "),
        )
      } else {
        let block_promise = runtime_template.block_promise(Some(block_id), compilation, "");
        let modules = modules_iter
          .map(|(_, _, request, dependency_id)| {
            runtime_template.module_raw(compilation, dependency_id, request, false)
          })
          .collect::<Vec<_>>()
          .join(", ");
        let module_raw = runtime_template
          .returning_function(&runtime_template.returning_function(&modules, ""), "");
        format!("return {block_promise}.then({module_raw});")
      };
      module_map.push((name.to_string(), str));
    }
    Self(module_map)
  }

  pub fn render(&self, runtime_template: &mut ModuleCodeTemplate) -> String {
    let module_map = self
      .0
      .iter()
      .map(|(name, factory)| {
        format!(
          "{}: {},",
          json_stringify_str(name),
          runtime_template.basic_function("", factory)
        )
      })
      .collect::<Vec<_>>()
      .join("\n");
    format!(
      r#"{{
  {module_map}
}}"#
    )
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct CodeGenerationDataExpose {
  pub module_map: ExposeModuleMap,
  pub module_map_runtime_requirements: RuntimeGlobals,
  pub share_scope: ShareScope,
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataExpose {}
