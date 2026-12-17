import { defineConfig, definePlugin } from '@rspack/cli';
import { Compilation, sources, SwcJsMinimizerRspackPlugin } from '@rspack/core';

let build = 0;

export default defineConfig({
  mode: 'production',
  devtool: 'source-map',
  optimization: {
    minimizer: [new SwcJsMinimizerRspackPlugin({ extractComments: true })],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tap(
          { name: 'Test', stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL },
          () => {
            // Only the input map changes on the second restart.
            const changed = build++ === 2;
            const code =
              '#!/usr/bin/env node\n/*! @license test */\nconsole.log(42);';
            compilation.emitAsset(
              'extra.js',
              new sources.SourceMapSource(code, 'extra.js', {
                version: 3,
                file: 'extra.js',
                sources: ['input.ts'],
                sourcesContent: [
                  changed ? '\nconsole.log(42);' : 'console.log(42);',
                ],
                names: [],
                mappings: changed ? ';;AACA' : ';;AAAA',
              }),
            );
          },
        );
      });
    }),
  ],
});
