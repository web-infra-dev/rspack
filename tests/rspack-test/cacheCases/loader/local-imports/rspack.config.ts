import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const root = import.meta.dirname;
const runs = [1, 1, 1, 1, 2, 3];
let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: false,
  cache: { type: 'persistent', maxMemoryGenerations: 0 },
  module: {
    rules: [
      { test: /input\.js$/, use: [{ loader: './loader.mjs', cache: true }] },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      const index = step++;
      // Reuse loader entries across differently named compilers.
      compiler.options.name = 'local-' + index;
      compiler.compilerPath = compiler.options.name;

      const helper = path.join(root, 'helper.mjs');
      if (index === 2) {
        // A timestamp-only change should still hit the content hash.
        const future = new Date(fs.statSync(helper).mtimeMs + 10_000);
        fs.utimesSync(helper, future, future);
      } else if (index === 3) {
        const file = path.join(root, 'package.json');
        const pkg = JSON.parse(fs.readFileSync(file, 'utf8'));
        fs.writeFileSync(file, JSON.stringify({ ...pkg, version: '2.0.0' }));
      } else if (index === 4) {
        fs.writeFileSync(helper, "export const value = 'helper-v2';\n");
      } else if (index === 5) {
        const cycle = path.join(root, 'cycle-b.mjs');
        fs.writeFileSync(
          cycle,
          fs.readFileSync(cycle, 'utf8').replace('cycle-v1', 'cycle-v2'),
        );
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
