// Parallel loaders require Node.js worker threads.
export default () => !process.env.WASM;
