use std::borrow::Cow;

use rspack_error::Diagnostic;

use crate::{ContextOptions, ContextTypePrefix, Dependency};

pub trait ContextDependency: Dependency {
  fn request(&self) -> &crate::Request;
  fn options(&self) -> &ContextOptions;
  fn resource_identifier(&self) -> Cow<'_, str>;

  fn get_optional(&self) -> bool {
    false
  }

  fn type_prefix(&self) -> ContextTypePrefix;

  fn critical(&self) -> Option<Diagnostic>;
  fn set_critical(&self, critical: Option<Diagnostic>);
}

pub trait AsContextDependency {
  fn as_context_dependency(&self) -> Option<&dyn ContextDependency> {
    None
  }
}

impl<T: ContextDependency> AsContextDependency for T {
  fn as_context_dependency(&self) -> Option<&dyn ContextDependency> {
    Some(self)
  }
}
