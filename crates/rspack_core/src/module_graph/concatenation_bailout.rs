use std::borrow::Cow;

use crate::{Compilation, ExportInfo, ModuleConcatenationBailout, ModuleIdentifier, ModuleType};

/// The reason a module cannot be concatenated, kept inline until diagnostics are read.
/// Cloning a module graph snapshot also copies any affected export IDs.
#[derive(Debug, Clone)]
pub enum ConcatenationBailout {
  Build(ModuleConcatenationBailout),
  NotEsModule,
  UnsupportedModule(ModuleType),
  UnsupportedExternal(&'static str),
  AsyncWasm,
  CssMissingExportConfig,
  ConditionalCssStyle,
  CssStyleCycleCheck,
  NoJavaScriptSource,
  Async,
  NotStrict,
  NoChunks,
  Entry,
  Deferred,
  UnresolvedReexports(Vec<ExportInfo>),
  DynamicExports(Vec<ExportInfo>),
}

impl ConcatenationBailout {
  pub fn detail(&self, module: ModuleIdentifier, compilation: &Compilation) -> Cow<'static, str> {
    match self {
      Self::Build(reason) => reason.message(module),
      Self::NotEsModule => "Module is not an ECMAScript module".into(),
      Self::UnsupportedModule(ty) => {
        format!("Module Concatenation is not implemented for {ty}").into()
      }
      Self::UnsupportedExternal(ty) => format!("{ty} externals can't be concatenated").into(),
      Self::AsyncWasm => {
        "Module Concatenation is not implemented for AsyncWasmParserAndGenerator".into()
      }
      Self::CssMissingExportConfig => {
        "CSS module is not configured with exportsOnly or exportType".into()
      }
      Self::ConditionalCssStyle => "Conditional CSS style exports cannot be concatenated".into(),
      Self::CssStyleCycleCheck => {
        "Its @import can be a cycle, which is checked when it runs".into()
      }
      Self::NoJavaScriptSource => "Module has no JavaScript source".into(),
      Self::Async => "Module is async".into(),
      Self::NotStrict => "Module is not in strict mode".into(),
      Self::NoChunks => "Module is not in any chunk".into(),
      Self::Entry => "Module is an entry point".into(),
      Self::Deferred => "Module is deferred".into(),
      Self::UnresolvedReexports(exports) | Self::DynamicExports(exports) => {
        let dynamic = matches!(self, Self::DynamicExports(_));
        let mut message = if dynamic {
          "List of module exports is dynamic ("
        } else {
          "Reexports in this module do not have a static target ("
        }
        .to_owned();
        for (index, export) in exports.iter().enumerate() {
          if index != 0 {
            message.push_str(", ");
          }
          let info = export.as_data(&compilation.exports_info_artifact);
          message.push_str(info.name().map_or("other exports", |name| name.as_str()));
          message.push_str(" : ");
          if dynamic {
            message.push_str(info.get_provided_info());
            message.push_str(" and ");
          }
          message.push_str(&info.get_used_info());
        }
        message.push(')');
        message.into()
      }
    }
  }
}
