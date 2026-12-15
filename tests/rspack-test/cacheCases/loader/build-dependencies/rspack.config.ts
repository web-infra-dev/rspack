import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const root = import.meta.dirname;
const runs = [2, 2, 4, 4, 6, 8, 10, 12, 13, 15];
let step = 0;

export default defineConfig({
  mode: 'development',
  incremental: false,
  cache: { type: 'persistent', maxMemoryGenerations: 0 },
  module: {
    rules: [
      {
        test: /(entry|second)\.js$/,
        use: [{ loader: './loader.mjs', cache: true }],
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      const index = step++;
      // Reuse loader entries across differently named compilers.
      compiler.options.name = 'add-build-' + index;
      compiler.compilerPath = compiler.options.name;

      const helper = path.join(root, 'config-helper.mjs');
      const directory = path.join(root, 'tracked-dir');
      const missing = path.join(root, 'missing.txt');
      const secondOnly = path.join(root, 'second-only.txt');
      const file = path.join(root, 'file-dep.txt');
      switch (index) {
        case 2:
          fs.writeFileSync(helper, "export const cfg = 'cfg-v2';\n");
          break;
        case 4:
          fs.writeFileSync(path.join(directory, 'b.txt'), 'dir-b1');
          break;
        case 5:
          fs.writeFileSync(path.join(directory, 'b.txt'), 'dir-b2');
          break;
        case 6:
          fs.writeFileSync(missing, 'present');
          break;
        case 7:
          fs.unlinkSync(missing);
          break;
        case 8:
          fs.writeFileSync(secondOnly, 'second-v2');
          break;
        case 9:
          fs.writeFileSync(file, 'file-v2');
          break;
      }

      compiler.hooks.done.tap('LoaderCache', (stats) => {
        const { compilation } = stats;
        expect(stats.hasErrors(), stats.toString('errors-only')).toBe(false);
        expect(fs.readFileSync(path.join(root, 'runs.txt'), 'utf8')).toBe(
          'x'.repeat(runs[index]),
        );

        for (const dep of [
          path.join(root, 'config.mjs'),
          directory,
          missing,
          secondOnly,
        ]) {
          expect(compilation.buildDependencies.has(dep)).toBe(true);
        }
        expect(compilation.fileDependencies.has(file)).toBe(true);
      });
    }),
  ],
});
