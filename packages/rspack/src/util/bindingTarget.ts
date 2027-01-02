import binding from '@rspack/binding';

// Node.js and browser WASI bindings both use JavaScript for file output.
// The target marker also covers automatic fallback to WASI in Node.js.
export const IS_WASI_BINDING =
  '__napiBindingTarget' in binding &&
  binding.__napiBindingTarget === 'wasm32-wasi';

// WASI restrictions on parallel loaders and workers apply only in Node.js.
// The browser build has its own parallel loader and worker pool stubs.
export const IS_NODE_WASI_BINDING = !IS_BROWSER && IS_WASI_BINDING;
