use std::fmt::Write;

use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  DependencyCodeGeneration, DependencyId, DependencyRange, DependencyTemplate,
  DependencyTemplateType, TemplateContext, TemplateReplaceSource,
};

#[cacheable]
#[derive(Debug)]
pub struct ESMAcceptDependency {
  range: DependencyRange,
  has_callback: bool,
  dependency_ids: Vec<DependencyId>,
}

impl ESMAcceptDependency {
  pub fn new(
    range: DependencyRange,
    has_callback: bool,
    dependency_ids: Vec<DependencyId>,
  ) -> Self {
    Self {
      range,
      has_callback,
      dependency_ids,
    }
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMAcceptDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMAcceptDependencyTemplate::template_type())
  }
}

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

    let mut content = String::new();
    let module_graph = compilation.get_module_graph();
    for id in &dep.dependency_ids {
      let Some(target) = module_graph.module_identifier_by_dependency_id(id) else {
        continue;
      };
      let Some(bindings) = emitted_imports
        .as_ref()
        .and_then(|imports| imports.get(target))
      else {
        continue;
      };

      let module_dependency = module_graph
        .dependency_by_id(id)
        .as_module_dependency()
        .expect("should be module dependency");
      let target_module = module_graph.module_by_identifier(target);
      for binding in bindings {
        let condition = runtime_template.runtime_condition_expression(
          &compilation.build_chunk_graph_artifact.chunk_graph,
          Some(&binding.runtime_condition),
          *runtime,
        );
        let (mut stmts, default_interop) = runtime_template.import_statement(
          *module,
          compilation,
          target_module,
          &binding.import_var,
          module_dependency.request(),
          binding.phase,
          true,
        );
        if default_interop {
          runtime_template.mark_default_interop(&binding.import_var);
          stmts.push_str(&runtime_template.default_interop_statement(&binding.import_var, true));
        }
        if condition == "true" {
          content.push_str(&stmts);
        } else {
          writeln!(content, "if ({condition}) {{\n{stmts}\n}}")
            .expect("infallible write to String");
        }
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
