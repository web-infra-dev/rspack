import {
  CssExtractRspackPlugin,
  HotModuleReplacementPlugin,
} from '@rspack/core';
import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node',
  devtool: 'source-map',
  externals: ['source-map'],
  externalsType: 'commonjs',
  optimization: {
    innerGraph: false,
    concatenateModules: false,
    inlineExports: false,
    minimize: false,
  },
  plugins: [
    new CssExtractRspackPlugin(),
    new HotModuleReplacementPlugin(),
    definePlugin((compiler) => {
      compiler.hooks.done.tap('local-dce', (stats) => {
        const json = stats.toJson({
          all: false,
          modules: true,
          orphanModules: true,
          reasons: true,
          usedExports: true,
          chunks: true,
        });
        const lib = json.modules?.find((m) => m.name === './lib.js');
        expect(lib?.usedExports).toEqual([]);
        expect(lib?.reasons?.map((reason) => reason.type)).toEqual([
          'esm import',
        ]);
        expect(json.chunks).toHaveLength(1);
      });
    }),
  ],
});
