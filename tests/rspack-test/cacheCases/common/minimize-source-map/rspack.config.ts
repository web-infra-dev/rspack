import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { Compilation, sources, SwcJsMinimizerRspackPlugin } from '@rspack/core';

const location = path.join(import.meta.dirname, 'cache');
// Keep the input deterministic and hard to compress in the filesystem cache.
const original =
  'console.log(42);\n//' +
  createHash('shake256', { outputLength: 256 * 1024 }).digest('hex');

let buildIndex = 0;

export default defineConfig({
  mode: 'production',
  devtool: 'source-map',
  cache: { type: 'persistent', storage: { type: 'filesystem', location } },
  optimization: {
    minimizer: [new SwcJsMinimizerRspackPlugin({ extractComments: true })],
  },
  plugins: [
    definePlugin((compiler) => {
      // On the second restart only the input mapping changes.
      const mappings = buildIndex++ < 2 ? ';;AAAA' : ';;AACA';
      compiler.hooks.thisCompilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tap(
          { name: 'Test', stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL },
          () => {
            const code =
              '#!/usr/bin/env node\n/*! @license test */\nconsole.log(42);';
            compilation.emitAsset(
              'extra.js',
              new sources.SourceMapSource(code, 'extra.js', {
                version: 3,
                file: 'extra.js',
                sources: ['input.ts'],
                sourcesContent: [original],
                names: [],
                mappings,
              }),
            );
          },
        );
      });
      compiler.cache.hooks.shutdown.tap('Test', () => {
        // Even a compressed copy of this input would exceed the rest of the cache.
        let size = 0;
        const files = fs.readdirSync(location, {
          recursive: true,
          encoding: 'utf8',
        });
        for (const file of files) {
          const stat = fs.statSync(path.join(location, file));
          if (stat.isFile()) size += stat.size;
        }
        expect(size).toBeLessThan(original.length / 2);
      });
    }),
  ],
});
