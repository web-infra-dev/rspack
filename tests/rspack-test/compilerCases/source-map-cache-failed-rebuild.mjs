import { promisify } from 'node:util';
import { Compilation } from '@rspack/core';

let swapEntries = false;

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'commits cached source maps only after processAssets succeeds',
  options() {
    return {
      mode: 'development',
      entry: () =>
        swapEntries ? { a: './b', b: './a' } : { a: './a', b: './b' },
      devtool: 'source-map',
      cache: true,
      incremental: false,
    };
  },
  async build(context, compiler) {
    const run = promisify(compiler.run.bind(compiler));
    let failAt;
    compiler.hooks.thisCompilation.tap('FailOnce', (compilation) => {
      if (failAt === undefined) return;
      compilation.hooks.processAssets.tap(
        { name: 'FailOnce', stage: failAt },
        () => {
          throw new Error('intentional processAssets failure');
        },
      );
    });

    async function expectHits(hits) {
      const stats = await run();
      const { logging } = stats.toJson({ all: false, logging: 'verbose' });
      const counter = logging['rspack.SourceMapDevToolPlugin'].entries.find(
        (entry) => entry.type === 'cache',
      );
      expect(counter.message).toContain(`(${hits}/2)`);
    }

    await expectHits(0);
    failAt = Compilation.PROCESS_ASSETS_STAGE_ADDITIONS;
    await expect(run()).rejects.toThrow('intentional processAssets failure');
    failAt = undefined;
    await expectHits(2);

    // Both new maps are generated before this failure. The retry needs the old maps.
    swapEntries = true;
    failAt = Compilation.PROCESS_ASSETS_STAGE_REPORT;
    await expect(run()).rejects.toThrow('intentional processAssets failure');
    failAt = undefined;
    swapEntries = false;
    await expectHits(2);

    swapEntries = true;
    await expectHits(0);
    await expectHits(2);
    // A successful replacement evicts both old versions.
    swapEntries = false;
    await expectHits(0);
  },
};
