import path from 'node:path';
import { CopyRspackPlugin } from '@rspack/core';

export default {
  cache: true,
  incremental: true,
  target: 'node',
  watchOptions: { ignored: /[\\/]assets[\\/]/ },
  plugins: [
    new CopyRspackPlugin({
      patterns: [{ from: 'assets/source/*.txt', to: 'copied', toType: 'dir' }],
    }),
    (compiler) => {
      const trigger = path.join(compiler.context, 'trigger.txt');
      const source = path.join(compiler.context, 'assets/source/one.txt');
      let step = 0;
      // A removal before the initial watch scan finishes can go unnoticed.
      compiler.hooks.thisCompilation.tap('CopyCache', (compilation) => {
        compilation.fileDependencies.add(trigger);
      });
      compiler.hooks.watchRun.tap('CopyCache', () => {
        if (!compiler.modifiedFiles?.has(trigger)) return;
        if (step === 1) {
          compiler.removedFiles = new Set([source]);
          compiler.modifiedFiles = new Set();
        } else {
          compiler.modifiedFiles = new Set([source]);
        }
      });
      compiler.hooks.done.tap('CopyCache', (stats) => {
        const { compilation } = stats;
        const { logging } = stats.toJson({ all: false, logging: 'verbose' });
        const counter = logging['rspack.CopyRspackPlugin'].entries.find(
          (entry) => entry.type === 'cache',
        );
        if (step === 1 || step === 2) {
          expect(compilation.errors[0].name).toBe('CopyRspackPlugin Error');
        }
        // Failed patterns must be evicted, even when only the entry changes.
        expect(counter.message).toContain('(0/1)');
        const expected = ['before\n', undefined, undefined, 'after\n'];
        expect(
          compilation
            .getAsset('copied/assets/source/one.txt')
            ?.source.source()
            .toString(),
        ).toBe(expected[step]);
        step++;
      });
    },
  ],
};
