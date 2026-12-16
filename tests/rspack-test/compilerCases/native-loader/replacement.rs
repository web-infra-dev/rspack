use rspack_native_loader_sdk::{Diagnostic, Loader, Output, Transform, register_loader};

struct Replacement;

impl Loader for Replacement {
  fn new(_: &[u8]) -> Result<Self, Diagnostic> {
    Ok(Self)
  }
  fn transform(&self, _: Transform<'_>) -> Result<Output, Diagnostic> {
    Ok(Output {
      code: "export const n = 77;".to_string(),
      map: None,
    })
  }
}
register_loader!(Replacement);
