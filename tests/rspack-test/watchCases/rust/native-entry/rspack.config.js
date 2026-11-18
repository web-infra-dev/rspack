const { rspack } = require('@rspack/core');

/** @type {import("@rspack/core").Configuration} */
module.exports = {
  plugins: [
    new rspack.experiments.RustNativePlugin({
      entries: { greeter: './crate/Cargo.toml' },
      targetDir: './target',
    }),
  ],
};
