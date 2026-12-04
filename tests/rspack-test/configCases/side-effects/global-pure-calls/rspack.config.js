module.exports = [false, true].map((pureFunctions) => ({
  externals: {
    fs: 'node-commonjs fs',
  },
  experiments: { pureFunctions },
  module: {
    rules: [{ test: /[\\/]iterable\.js$/, sideEffects: false }],
  },
  optimization: {
    sideEffects: true,
    moduleIds: 'named',
    concatenateModules: false,
    minimize: false,
  },
}));
