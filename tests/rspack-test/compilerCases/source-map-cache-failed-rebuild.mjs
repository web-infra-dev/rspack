import { promisify } from 'node:util';
import { Compilation } from '@rspack/core';

let swapEntries = false;

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'reuses only matching source maps after a processAssets failure',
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
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo['|rspack.SourceMapDevToolPlugin']).toEqual({
        hits,
        misses: 2 - hits,
        reused: hits,
        stores: 2 - hits,
      });
      for (const name of ['a', 'b']) {
        const map = stats.compilation.getAsset(`${name}.js.map`);
        const { sourcesContent } = JSON.parse(map.source.source().toString());
        const source = swapEntries ? (name === 'a' ? 'b' : 'a') : name;
        expect(sourcesContent.join('')).toContain(`This is ${source}`);
      }
    }

    await expectHits(0);
    failAt = Compilation.PROCESS_ASSETS_STAGE_ADDITIONS;
    await expect(run()).rejects.toThrow('intentional processAssets failure');
    failAt = undefined;
    await expectHits(2);

    // The new maps are already cached when the report stage fails.
    swapEntries = true;
    failAt = Compilation.PROCESS_ASSETS_STAGE_REPORT;
    await expect(run()).rejects.toThrow('intentional processAssets failure');
    failAt = undefined;
    await expectHits(2);
    swapEntries = false;
    await expectHits(0);

    swapEntries = true;
    await expectHits(0);
    await expectHits(2);
    // A successful replacement evicts both old versions.
    swapEntries = false;
    await expectHits(0);
  },
};
