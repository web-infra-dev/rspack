import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const root = import.meta.dirname;
const runs = [1, 1, 2, 3];
let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: false,
  cache: { type: 'persistent', maxMemoryGenerations: 0 },
  snapshot: { module: { timestamp: true, hash: true } },
  plugins: [
    definePlugin((compiler) => {
      const index = step++;
      // Reuse loader entries across differently named compilers.
      compiler.options.name = 'inherited-' + index;
      compiler.compilerPath = compiler.options.name;

      const contextDir = path.join(root, index < 2 ? 'ctx-one' : 'ctx-two');
      const missingFile = path.join(
        root,
        index < 3 ? 'miss-one.txt' : 'miss-two.txt',
      );
      if (index === 0) {
        fs.mkdirSync(path.join(root, 'ctx-one'));
        fs.mkdirSync(path.join(root, 'ctx-two'));
      }
      compiler.options.module.rules.push({
        test: /input\.js$/,
        use: [
          { loader: './consumer.mjs', cache: true },
          { loader: './producer.mjs', options: { contextDir, missingFile } },
        ],
      });

      compiler.hooks.done.tap('LoaderCache', (stats) => {
        const { compilation } = stats;
        expect(stats.hasErrors(), stats.toString('errors-only')).toBe(false);
        expect(fs.readFileSync(path.join(root, 'runs.txt'), 'utf8')).toBe(
          'x'.repeat(runs[index]),
        );

        expect(
          fs.readFileSync(path.join(root, 'uncached-runs.txt'), 'utf8'),
        ).toBe('x'.repeat(index + 1));
        expect(compilation.contextDependencies.has(contextDir)).toBe(true);
        expect(compilation.missingDependencies.has(missingFile)).toBe(true);
      });
    }),
  ],
});
