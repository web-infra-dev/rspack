import path from 'node:path';

const filename = '[name]-[contenthash:16].js';

export default ['a', 'b'].map((version) => ({
  context: import.meta.dirname,
  mode: 'production',
  target: 'web',
  devtool: 'source-map',
  entry: {
    shared: { import: './shared.js', runtime: 'runtime' },
    app: { import: `./${version}.js`, dependOn: 'shared' },
  },
  output: {
    path: path.join(import.meta.dirname, 'dist', version),
    module: true,
    chunkFormat: 'module',
    chunkLoading: 'import',
    filename,
    chunkFilename: filename,
    sourceMapFilename: `${filename}.map`,
  },
  optimization: {
    moduleIds: 'deterministic',
    chunkIds: 'deterministic',
    realContentHash: true,
    minimize: false,
  },
}));
