import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';
import { rspack } from '@rspack/core';

export default defineConfig({
  entry: {
    main: './src/index.js',
  },
  mode: 'development',
  plugins: [
    new rspack.HtmlRspackPlugin({
      template: './src/index.html',
    }),
    function test(compiler: Compiler) {
      const assets: string[] = [];
      Object.assign(compiler, { assets });
      // Each rebuild has its own emissions, even when HMR coalesces updates.
      compiler.hooks.emit.tap('test', () => {
        assets.length = 0;
      });
      compiler.hooks.assetEmitted.tap('test', (name) => {
        if (name.includes('.hot-update.')) {
          return;
        }
        assets.push(name);
      });
    },
  ],
  optimization: {
    chunkIds: 'named',
  },
  output: { clean: true },
  lazyCompilation: false,
});
