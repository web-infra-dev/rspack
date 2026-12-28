fn main() {
  println!("cargo:rerun-if-changed=build.rs");

  #[cfg(feature = "plugin")]
  wasi::generate().expect("generate Wasmtime bindings for legacy WASI");
}

#[cfg(feature = "plugin")]
mod wasi {
  use std::{
    env,
    fs::File,
    io::{self, BufWriter, Write},
    path::PathBuf,
  };

  use wasi_common::snapshots::{preview_0, preview_1};
  use witx::{Document, WasmType};

  pub(super) fn generate() -> io::Result<()> {
    #[expect(
      clippy::disallowed_types,
      reason = "Cargo supplies OUT_DIR as a native filesystem path"
    )]
    let path = PathBuf::from(env::var_os("OUT_DIR").expect("missing Cargo output directory"));
    let mut out = BufWriter::new(File::create(path.join("wasi.rs"))?);
    writeln!(
      out,
      "pub(super) fn add_to_linker<T: 'static>(
        linker: &mut Linker<T>,
        get_wasi: impl Fn(&mut T) -> &mut WasiCtx + Copy + Send + Sync + 'static,
      ) -> wasmtime::Result<()> {{"
    )?;
    write_imports(&mut out, "preview_0", &preview_0::metadata::document())?;
    write_imports(&mut out, "preview_1", &preview_1::metadata::document())?;
    writeln!(out, "  Ok(())\n}}")?;
    out.flush()
  }

  // Get both import names and Wasm signatures from the same WITX used by
  // wasi-common to generate its host functions.
  fn write_imports(out: &mut impl Write, snapshot: &str, document: &Document) -> io::Result<()> {
    for module in document.modules() {
      let namespace = module.name.as_str();
      for function in module.funcs() {
        let name = function.name.as_str();
        let (params, results) = function.wasm_signature();
        let result = match results.as_slice() {
          [] => "()",
          [result] => rust_type(*result),
          _ => panic!("unexpected results in {namespace}::{name}"),
        };
        let arguments = params
          .iter()
          .enumerate()
          .map(|(index, param)| format!("arg{index}: {}", rust_type(*param)))
          .collect::<Vec<_>>()
          .join(", ");
        writeln!(
          out,
          "  link_import!(linker, get_wasi, {namespace:?}, {name:?},
            wasi_common::snapshots::{snapshot}::{namespace}::{name},
            ({arguments}) -> {result});"
        )?;
      }
    }
    Ok(())
  }

  fn rust_type(wasm_type: WasmType) -> &'static str {
    match wasm_type {
      WasmType::I32 => "i32",
      WasmType::I64 => "i64",
      WasmType::F32 => "f32",
      WasmType::F64 => "f64",
    }
  }
}
