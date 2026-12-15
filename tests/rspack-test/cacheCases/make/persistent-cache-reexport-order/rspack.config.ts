import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { NormalModule } from '@rspack/core';

const barrel = path.join(import.meta.dirname, 'barrel.js');
let cold: { bytes: Buffer; hash: string | null } | undefined;

export default defineConfig({
  mode: 'development',
  target: 'node',
  devtool: false,
  incremental: false,
  cache: {
    type: 'persistent',
    buildDependencies: [import.meta.filename],
    storage: {
      type: 'filesystem',
      location: path.join(import.meta.dirname, '.cache'),
    },
  },
  optimization: {
    minimize: false,
    concatenateModules: false,
    inlineExports: false,
    usedExports: false,
    splitChunks: false,
    runtimeChunk: false,
  },
  output: { filename: 'main.js' },
  plugins: [
    definePlugin((compiler) => {
      let builds = 0;
      compiler.hooks.compilation.tap('ReexportOrder', (compilation) => {
        compilation.hooks.buildModule.tap('ReexportOrder', (module) => {
          if (module instanceof NormalModule && module.resource === barrel)
            builds++;
        });
      });
      compiler.hooks.done.tap('ReexportOrder', ({ compilation, hash }) => {
        const bytes = fs.readFileSync(
          path.join(compiler.outputPath, 'main.js'),
        );
        const exclusions = [
          ...bytes
            .toString()
            .matchAll(/(\[[^\n]*\])\.indexOf\(__rspack_import_key\) < 0/g),
        ].map((match) => JSON.parse(match[1]));
        expect(exclusions).toEqual([
          [
            'default',
            ...Array.from(
              { length: 24 },
              (_, i) => 'item' + String(i).padStart(2, '0'),
            ),
            'viaStar',
          ],
        ]);
        expect(hash).toBe(compilation.fullHash);
        if (!cold) {
          expect(builds).toBe(1);
          cold = { bytes, hash: compilation.fullHash };
        } else {
          expect(builds).toBe(0);
          expect(compilation.fullHash).toBe(cold.hash);
          expect(bytes).toEqual(cold.bytes);
        }
      });
    }),
  ],
});
