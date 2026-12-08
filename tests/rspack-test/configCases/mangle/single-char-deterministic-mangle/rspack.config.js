/** @type {import("@rspack/core").Configuration} */
module.exports = {
  optimization: {
    mangleExports: 'deterministic',
    usedExports: true,
    providedExports: true,
    concatenateModules: false,
    inlineExports: false,
  },
};
