import binding from '@rspack/binding';

// The generated WASI loaders mark the active binding, including automatic fallback.
export const IS_WASI_BINDING =
  '__napiBindingTarget' in binding &&
  binding.__napiBindingTarget === 'wasm32-wasi';

export function isWasmBinding(): boolean {
  return !IS_BROWSER && IS_WASI_BINDING;
}
