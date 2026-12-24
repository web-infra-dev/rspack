mod icss_export;
mod icss_import;
mod icss_symbol;
mod import;
mod url;

pub use icss_export::*;
pub use icss_import::*;
pub use icss_symbol::*;
pub use import::*;
use rspack_core::{
  CssExportType, CssModuleRenderCondition, DependencyCategory, ResourceIdentifier,
  css_module_render_conditions_identifier, push_css_module_identifier_part,
};
pub use url::*;

pub(crate) fn create_css_dependency_resource_identifier<'a>(
  category: DependencyCategory,
  request: &str,
  render_conditions: impl IntoIterator<Item = &'a CssModuleRenderCondition>,
  export_type: Option<CssExportType>,
) -> ResourceIdentifier {
  let category = category.as_str();
  let mut identifier = String::with_capacity(category.len() + request.len() + 16);
  identifier.push_str(category);
  push_css_module_identifier_part(&mut identifier, request);

  if let Some(conditions_identifier) = css_module_render_conditions_identifier(render_conditions) {
    identifier.push('|');
    identifier.push_str(&conditions_identifier);
  }

  if let Some(export_type) = export_type {
    identifier.push('|');
    identifier.push_str("exportType=");
    identifier.push_str(&export_type.to_string());
  }

  identifier.into()
}
