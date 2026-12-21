use rspack_core::{BoxPlugin, DependencyCategory, PluginExt};

use crate::ExternalsPlugin;

pub fn http_externals_rspack_plugin(web_async: bool) -> BoxPlugin {
  ExternalsPlugin::http(if web_async {
    HttpPreset::WebAsync
  } else {
    HttpPreset::Web
  })
  .boxed()
}

pub fn css_http_externals_rspack_plugin() -> BoxPlugin {
  ExternalsPlugin::http(HttpPreset::Css).boxed()
}

#[derive(Debug)]
pub(crate) enum HttpPreset {
  Web,
  WebAsync,
  Css,
}

impl HttpPreset {
  pub(crate) fn default_type(&self) -> &'static str {
    match self {
      Self::WebAsync => "import",
      Self::Web | Self::Css => "module",
    }
  }

  pub(crate) fn external_type(
    &self,
    request: &str,
    category: DependencyCategory,
    issuer: Option<&str>,
  ) -> Option<&'static str> {
    let is_http = request.starts_with("//")
      || request.starts_with("https://")
      || request.starts_with("http://");

    if matches!(
      category,
      DependencyCategory::Url | DependencyCategory::BundleUrl | DependencyCategory::CssImport
    ) {
      if !is_http && !request.starts_with('#') {
        return None;
      }
      if matches!(self, Self::Css) && !issuer.is_some_and(is_css_issuer) {
        return None;
      }
      return Some(
        if matches!(
          category,
          DependencyCategory::Url | DependencyCategory::BundleUrl
        ) {
          "asset"
        } else {
          "css-import"
        },
      );
    }

    if !matches!(self, Self::Css) && (is_http || request.starts_with("std:")) {
      return Some(self.default_type());
    }
    None
  }
}

fn is_css_issuer(input: &str) -> bool {
  input.ends_with(".css") || input.contains(".css?")
}
