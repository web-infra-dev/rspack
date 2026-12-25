use std::fmt;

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
  pub fn detail(&self, module: ModuleIdentifier, compilation: &Compilation) -> impl fmt::Display {
    fmt::from_fn(move |f| {
      let exports = match self {
        Self::Build(reason) => return f.write_str(&reason.message(module)),
        Self::NotEsModule => return f.write_str("Module is not an ECMAScript module"),
        Self::UnsupportedModule(ty) => {
          return write!(f, "Module Concatenation is not implemented for {ty}");
        }
        Self::UnsupportedExternal(ty) => return write!(f, "{ty} externals can't be concatenated"),
        Self::AsyncWasm => {
          return f
            .write_str("Module Concatenation is not implemented for AsyncWasmParserAndGenerator");
        }
        Self::CssMissingExportConfig => {
          return f.write_str("CSS module is not configured with exportsOnly or exportType");
        }
        Self::ConditionalCssStyle => {
          return f.write_str("Conditional CSS style exports cannot be concatenated");
        }
        Self::NoJavaScriptSource => return f.write_str("Module has no JavaScript source"),
        Self::Async => return f.write_str("Module is async"),
        Self::NotStrict => return f.write_str("Module is not in strict mode"),
        Self::NoChunks => return f.write_str("Module is not in any chunk"),
        Self::Entry => return f.write_str("Module is an entry point"),
        Self::Deferred => return f.write_str("Module is deferred"),
        Self::UnresolvedReexports(exports) => {
          f.write_str("Reexports in this module do not have a static target (")?;
          exports
        }
        Self::DynamicExports(exports) => {
          f.write_str("List of module exports is dynamic (")?;
          exports
        }
      };
      for (index, export) in exports.iter().enumerate() {
        if index != 0 {
          f.write_str(", ")?;
        }
        let info = export.as_data(&compilation.exports_info_artifact);
        let name = info.name().map_or("other exports", |name| name.as_str());
        write!(f, "{name} : ")?;
        if matches!(self, Self::DynamicExports(_)) {
          write!(f, "{} and ", info.get_provided_info())?;
        }
        write!(f, "{}", info.get_used_info())?;
      }
      f.write_str(")")
    })
  }
}
