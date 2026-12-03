import { rspack, type DevTool, type RspackOptions } from '@rspack/core';

const devtools = [
  'source-map',
  'index-source-map',
  'index-source-map-debugids',
  'hidden-nosources-index-source-map',
] satisfies DevTool[];

export default devtools.map((devtool, index): RspackOptions => ({
  mode: 'development',
  target: 'node',
  devtool,
  node: { __dirname: false },
  externals: { 'source-map': 'commonjs source-map' },
  plugins: [
    new rspack.DefinePlugin({
      BUNDLE_FILENAME: JSON.stringify(`bundle${index}.js`),
      EXPECT_INDEXED_MAP: JSON.stringify(devtool.includes('index-source-map')),
      EXPECT_HIDDEN_MAP: JSON.stringify(devtool.startsWith('hidden-')),
      EXPECT_NO_SOURCES: JSON.stringify(devtool.includes('nosources')),
      EXPECT_DEBUG_ID: JSON.stringify(devtool.endsWith('-debugids')),
    }),
  ],
}));
