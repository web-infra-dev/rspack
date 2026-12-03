import { rspack } from '@rspack/core';

export default {
  mode: 'development',
  target: 'node',
  cache: false,
  devtool: 'source-map',
  node: { __dirname: false },
  externals: { 'source-map': 'commonjs source-map' },
  output: { filename: 'bundle.js' },
  plugins: [
    new rspack.DefinePlugin({
      EXPECT_INDEXED_MAP: JSON.stringify(
        process.env.RSPACK_EXPERIMENTAL_INDEXED_SOURCE_MAPS === '1',
      ),
    }),
  ],
};
