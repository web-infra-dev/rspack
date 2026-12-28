import binding from '@rspack/binding';

const WASI_DISPOSE_SYMBOL = Symbol.for('napi.rs.wasi.dispose');

export function isWasmBinding(): boolean {
  return (
    !IS_BROWSER &&
    (Boolean(process.env.WASM) ||
      Boolean(binding && WASI_DISPOSE_SYMBOL in binding))
  );
}
