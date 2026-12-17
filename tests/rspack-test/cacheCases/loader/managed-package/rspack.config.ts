import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const root = import.meta.dirname;
const runs = [1, 1, 2, 2, 3, 3, 4];
let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: false,
  cache: { type: 'persistent', maxMemoryGenerations: 0 },
  module: {
    rules: [
      { test: /input\.js$/, use: [{ loader: 'pkg-loader', cache: true }] },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      const index = step++;
      // Reuse loader entries across differently named compilers.
      compiler.options.name = 'nm-' + index;
      compiler.compilerPath = compiler.options.name;

      const pkg = path.join(root, 'node_modules/pkg-loader');
      if (index === 2) {
        const file = path.join(pkg, 'package.json');
        const metadata = JSON.parse(fs.readFileSync(file, 'utf8'));
        fs.writeFileSync(
          file,
          JSON.stringify({ ...metadata, version: '1.0.1' }),
        );
      }
      if (index >= 4) compiler.options.snapshot.unmanagedPaths = [pkg];
      if (index === 3 || index === 6) {
        const entry = path.join(pkg, 'lib/index.mjs');
        const source = fs.readFileSync(entry, 'utf8');
        const updated =
          index === 3 ? source.replace('v1', 'v2') : source.replace('v2', 'v3');
        expect(updated).not.toBe(source);
        fs.writeFileSync(entry, updated);
      }

      compiler.hooks.done.tap('LoaderCache', (stats) => {
        expect(stats.hasErrors(), stats.toString('errors-only')).toBe(false);
        expect(fs.readFileSync(path.join(root, 'runs.txt'), 'utf8')).toBe(
          'x'.repeat(runs[index]),
        );
      });
    }),
  ],
});
