import path from 'node:path';
import { CopyRspackPlugin } from '@rspack/core';

export default {
  cache: true,
  incremental: true,
  target: 'node',
  watchOptions: { ignored: /[\\/]assets[\\/]/ },
  plugins: [
    new CopyRspackPlugin({
      patterns: [
        { from: 'assets/source/*.txt', to: 'copied', toType: 'dir' },
        { from: 'assets/stable.txt', to: 'copied/stable.txt', toType: 'file' },
      ],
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
        compiler.removedFiles = new Set([source]);
        compiler.modifiedFiles = new Set([
          path.join(compiler.context, 'assets/stable.txt'),
        ]);
      });
      compiler.hooks.done.tap('CopyCache', (stats) => {
        const { compilation } = stats;
        const { logging } = stats.toJson({ all: false, logging: 'verbose' });
        const counter = logging['rspack.CopyRspackPlugin'].entries.find(
          (entry) => entry.type === 'cache',
        );
        // After the entry changes, only the successful sibling can be reused.
        expect(
          compilation.getAsset('copied/stable.txt').source.source().toString(),
        ).toBe(step === 0 ? 'before\n' : 'after\n');
        expect(counter.message).toContain(step === 2 ? '(1/2)' : '(0/2)');
        step++;
      });
    },
  ],
};
