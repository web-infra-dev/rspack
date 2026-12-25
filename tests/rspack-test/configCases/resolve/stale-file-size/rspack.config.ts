import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const directory = fs.realpathSync(
  fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-stale-size-')),
);
const file = path.join(directory, 'asset.txt');
fs.writeFileSync(file, 'original contents');

export default defineConfig({
  resolve: { alias: { 'temporary-asset': file } },
  module: { rules: [{ test: /\.txt$/, type: 'asset/source' }] },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.compilation.tap('ShrinkFile', (compilation) => {
          compilation.hooks.buildModule.tap('ShrinkFile', (module) => {
            if (module.nameForCondition() === file) {
              fs.writeFileSync(file, 'small');
            }
          });
        });
      },
    },
  ],
});
