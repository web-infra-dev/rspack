use std::sync::OnceLock;

use cow_utils::CowUtils;
use rspack_core::RuntimeModuleRuntimeRequirements;
use rspack_util::concat_string;

use crate::extract_runtime_globals_from_ejs;

/// An EJS source with its registration key suffix and lazily extracted requirements.
#[doc(hidden)]
pub struct RuntimeModuleTemplate {
  name: &'static str,
  source: &'static str,
  requirements: OnceLock<RuntimeModuleRuntimeRequirements>,
}

impl RuntimeModuleTemplate {
  pub const fn new(name: &'static str, source: &'static str) -> Self {
    Self {
      name,
      source,
      requirements: OnceLock::new(),
    }
  }

  pub fn source(&self) -> &'static str {
    self.source
  }

  pub fn key(&self, id: &str) -> String {
    if self.name.is_empty() {
      id.to_string()
    } else {
      concat_string!(id, "_", self.name)
    }
  }

  pub fn registration(&self, id: &str) -> (String, String) {
    // Normalize template text independently of any interpolated source.
    (
      self.key(id),
      self.source.cow_replace("\r\n", "\n").into_owned(),
    )
  }

  #[inline(never)]
  pub fn registrations(id: &str, templates: &[&Self]) -> Vec<(String, String)> {
    templates
      .iter()
      .map(|template| template.registration(id))
      .collect()
  }

  pub fn requirements(&self) -> RuntimeModuleRuntimeRequirements {
    *self
      .requirements
      .get_or_init(|| extract_runtime_globals_from_ejs(self.source))
  }
}

/// Declares `TEMPLATES` with a single source for registration and metadata extraction.
/// Fragment names are registration suffixes. Extra variables follow the scanned declarations.
#[doc(hidden)]
#[macro_export]
macro_rules! define_runtime_module_templates {
  (
    entry: $entry:literal,
    fragments: { $($fragment:ident: $path:literal),+ $(,)? },
    extra_variables: [$($variable:expr),* $(,)?] $(,)?
  ) => {
    struct RuntimeModuleTemplates {
      entry: $crate::RuntimeModuleTemplate,
      $($fragment: $crate::RuntimeModuleTemplate,)+
      variables: ::std::sync::OnceLock<Vec<&'static str>>,
    }

    static TEMPLATES: RuntimeModuleTemplates = RuntimeModuleTemplates {
      entry: $crate::RuntimeModuleTemplate::new("", include_str!($entry)),
      $($fragment: $crate::RuntimeModuleTemplate::new(stringify!($fragment), include_str!($path)),)+
      variables: ::std::sync::OnceLock::new(),
    };

    impl RuntimeModuleTemplates {
      fn registrations(&self, id: &str) -> Vec<(String, String)> {
        $crate::RuntimeModuleTemplate::registrations(id, &[&self.entry, $(&self.$fragment,)+])
      }

      fn variables(&self) -> &[&'static str] {
        self.variables.get_or_init(|| {
          let mut variables = $crate::extract_runtime_module_variables_from_ejs(&[
            self.entry.source(), $(self.$fragment.source(),)+
          ]);
          variables.extend_from_slice(&[$($variable),*]);
          variables
        })
      }
    }
  };
}
