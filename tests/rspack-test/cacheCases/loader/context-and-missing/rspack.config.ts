import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const root = import.meta.dirname;
const runs = [1, 1, 2, 3, 4, 4, 5];
let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: false,
  cache: { type: 'persistent', maxMemoryGenerations: 0 },
  snapshot: { module: { timestamp: true, hash: true } },
  module: {
    rules: [
      { test: /input\.js$/, use: [{ loader: './loader.mjs', cache: true }] },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      const index = step++;
      // Reuse loader entries across differently named compilers.
      compiler.options.name = 'ctx-' + index;
      compiler.compilerPath = compiler.options.name;

      const directory = path.join(root, 'watched');
      const missing = path.join(root, 'optional.txt');
      if (index === 2)
        fs.writeFileSync(path.join(directory, 'b.txt'), 'ctx-b1');
      if (index === 3)
        fs.writeFileSync(path.join(directory, 'b.txt'), 'ctx-b2');
      if (index === 4) fs.writeFileSync(missing, 'present-v1');
      if (index === 6) fs.unlinkSync(missing);

      compiler.hooks.done.tap('LoaderCache', (stats) => {
        const { compilation } = stats;
        expect(stats.hasErrors(), stats.toString('errors-only')).toBe(false);
        expect(fs.readFileSync(path.join(root, 'runs.txt'), 'utf8')).toBe(
          'x'.repeat(runs[index]),
        );

        expect(compilation.contextDependencies.has(directory)).toBe(true);
        expect(compilation.missingDependencies.has(missing)).toBe(true);
      });
    }),
  ],
});
