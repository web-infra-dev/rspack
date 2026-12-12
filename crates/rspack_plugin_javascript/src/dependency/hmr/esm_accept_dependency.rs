use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  DependencyCodeGeneration, DependencyId, DependencyLocation, DependencyRange, DependencyTemplate,
  DependencyTemplateType, ImportPhase, TemplateContext, TemplateReplaceSource,
};

#[cacheable]
#[derive(Debug)]
pub struct ESMAcceptDependency {
  range: DependencyRange,
  has_callback: bool,
  dependency_ids: Vec<DependencyId>,
  loc: Option<DependencyLocation>,
}

impl ESMAcceptDependency {
  pub fn new(
    range: DependencyRange,
    has_callback: bool,
    dependency_ids: Vec<DependencyId>,
    loc: Option<DependencyLocation>,
  ) -> Self {
    Self {
      range,
      has_callback,
      dependency_ids,
      loc,
    }
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMAcceptDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMAcceptDependencyTemplate::template_type())
  }
}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ESMAcceptDependencyTemplate;

impl ESMAcceptDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Custom("ESMAcceptDependency")
  }
}

impl DependencyTemplate for ESMAcceptDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMAcceptDependency>()
      .expect("ESMAcceptDependencyTemplate should be used for ESMAcceptDependency");

    let TemplateContext {
      compilation,
      emitted_imports,
      module,
      runtime,
      runtime_template,
      ..
    } = code_generatable_context;

    let mut content = String::default();
    let module_graph = compilation.get_module_graph();
    let module_identifier = module.identifier();
    for id in &dep.dependency_ids {
      let target_module = module_graph.get_module_by_dependency_id(id);
      let Some(runtime_condition) =
        target_module.and_then(|target| emitted_imports.as_ref()?.get(&target.identifier()))
      else {
        continue;
      };

      let condition = runtime_template.runtime_condition_expression(
        &compilation.build_chunk_graph_artifact.chunk_graph,
        Some(runtime_condition),
        *runtime,
      );
      let module_dependency = module_graph
        .dependency_by_id(id)
        .as_module_dependency()
        .expect("should be module dependency");
      let phase = ImportPhase::Evaluation;
      let import_var = compilation.get_import_var(
        module_identifier,
        target_module,
        module_dependency.user_request(),
        phase,
        *runtime,
      );
      let (mut stmts, default_interop) = runtime_template.import_statement(
        *module,
        compilation,
        id,
        &import_var,
        module_dependency.request(),
        phase,
        true,
      );
      if default_interop {
        runtime_template.default_interop_var(&import_var);
        stmts.push_str(&runtime_template.default_interop_statement(&import_var, true));
      }
      if condition == "true" {
        content.push_str(&stmts);
      } else {
        content.push_str(format!("if ({condition}) {{\n").as_str());
        content.push_str(&stmts);
        content.push_str("\n}\n");
      }
    }

    if dep.has_callback {
      source.insert(
        dep.range.start,
        format!("function(__rspack_hmr_outdated) {{\n{content}("),
        None,
      );
      source.insert_static(
        dep.range.end,
        ")(__rspack_hmr_outdated); }.bind(this)",
        None,
      );
    } else {
      source.insert(
        dep.range.start,
        format!(", function(){{\n{content}\n}}"),
        None,
      );
    }
  }
}
