use std::fmt::Write;

use rspack_core::{
  ContextDependency, ContextMode, ContextModulePattern, ContextOptions, DependencyRange,
  GroupOptions, ReferencedSpecifier, ResourceIdentifier, TemplateContext, TemplateReplaceSource,
};

mod amd_require_context_dependency;
mod common_js_require_context_dependency;
mod import_context_dependency;
mod import_meta_context_dependency;
mod import_meta_resolve_context_dependency;
mod require_context_dependency;
mod require_resolve_context_dependency;
mod url_context_dependency;

pub use amd_require_context_dependency::{
  AMDRequireContextDependency, AMDRequireContextDependencyTemplate,
};
pub use common_js_require_context_dependency::{
  CommonJsRequireContextDependency, CommonJsRequireContextDependencyTemplate,
};
pub use import_context_dependency::{ImportContextDependency, ImportContextDependencyTemplate};
pub use import_meta_context_dependency::{
  ImportMetaContextDependency, ImportMetaContextDependencyTemplate,
};
pub use import_meta_resolve_context_dependency::{
  ImportMetaResolveContextDependency, ImportMetaResolveContextDependencyTemplate,
};
use itertools::Itertools;
pub use require_context_dependency::{RequireContextDependency, RequireContextDependencyTemplate};
pub use require_resolve_context_dependency::{
  RequireResolveContextDependency, RequireResolveContextDependencyTemplate,
};
pub use url_context_dependency::{URLContextDependency, URLContextDependencyTemplate};

fn create_resource_identifier_for_context_dependency(
  context: Option<&str>,
  options: &ContextOptions,
) -> ResourceIdentifier {
  let mut id = String::new();
  id += "context";
  if let Some(context) = context {
    id += context;
  }
  id += "|ctx request";
  id += &options.request;
  id += if options.recursive { " true" } else { " false" };
  match &options.pattern {
    ContextModulePattern::RegExp(r) => {
      id += " ";
      id += &r.to_source_string();
    }
    ContextModulePattern::Glob(g) if !g.is_empty() => {
      id += " ";
      id += &ContextModulePattern::glob_patterns_to_string(g);
    }
    ContextModulePattern::Glob(_) | ContextModulePattern::None => {}
  }
  if let Some(include) = &options.include {
    id += " include: ";
    id += &include.to_source_string();
  }
  if let Some(exclude) = &options.exclude {
    id += " exclude: ";
    id += &exclude.to_source_string();
  }
  id += " ";
  id += options.mode.as_str();
  if let Some(GroupOptions::ChunkGroup(group)) = &options.group_options {
    if let Some(chunk_name) = &group.name {
      id += " chunkName:";
      if !chunk_name.is_empty() {
        id += " ";
        id += chunk_name;
      }
    }
    id += " groupOptions: {";
    if let Some(o) = group.prefetch_order {
      write!(id, "prefetchOrder: {o},").expect("infallible write to String");
    }
    if let Some(o) = group.preload_order {
      write!(id, "preloadOrder: {o},").expect("infallible write to String");
    }
    if let Some(o) = group.fetch_priority {
      write!(id, "fetchPriority: {o},").expect("infallible write to String");
    }
    id += "}";
  }
  if let Some(specifiers) = &options.referenced_specifiers {
    id += " referencedExports:";
    if !specifiers.is_empty() {
      id += " ";
      id += &specifiers
        .iter()
        .map(ReferencedSpecifier::to_identifier_string)
        .join(", ");
    }
  }
  if let Some(glob) = &options.glob {
    if let Some(import) = &glob.import {
      id += " globImport:";
      if !import.is_empty() {
        id += " ";
        id += import;
      }
    }
    if glob.exhaustive {
      id += " globExhaustive";
    }
    if !glob.case_sensitive {
      id += " globCaseInsensitive";
    }
  }
  id.into()
}

fn context_dependency_template_as_require_call(
  dep: &dyn ContextDependency,
  source: &mut TemplateReplaceSource,
  code_generatable_context: &mut TemplateContext,
  range: &DependencyRange,
  value_range: Option<&DependencyRange>,
) {
  let TemplateContext {
    compilation,
    runtime_template,
    ..
  } = code_generatable_context;
  let id = dep.id();

  let mut expr = runtime_template.module_raw(compilation, id, dep.request(), false);

  if compilation
    .get_module_graph()
    .module_graph_module_by_dependency_id(id)
    .is_some()
    && let Some(value_range) = value_range
  {
    for (content, start, end) in &dep.options().replaces {
      source.replace(*start, *end, content.clone(), None);
    }
    source.replace_static(value_range.end, range.end, ")", None);
    expr.reserve_exact(1);
    expr.push('(');
    source.replace(range.start, value_range.start, expr, None);
    return;
  }
  source.replace(range.start, range.end, expr, None);
}

fn context_dependency_template_as_id(
  dep: &dyn ContextDependency,
  source: &mut TemplateReplaceSource,
  code_generatable_context: &mut TemplateContext,
  range: &DependencyRange,
) {
  let TemplateContext {
    compilation,
    runtime_template,
    ..
  } = code_generatable_context;
  let id = dep.id();

  let expr = runtime_template.module_raw(
    compilation,
    id,
    dep.request(),
    dep.options().mode == ContextMode::Weak,
  );

  if compilation
    .get_module_graph()
    .module_graph_module_by_dependency_id(id)
    .is_none()
  {
    source.replace(range.start, range.end, expr, None);
    return;
  }

  for (content, start, end) in &dep.options().replaces {
    source.replace(*start, *end, content.clone(), None);
  }

  source.replace(range.start, range.start, format!("{expr}.resolve("), None);
  source.replace_static(range.end, range.end, ")", None);
}
