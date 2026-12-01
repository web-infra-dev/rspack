import assert from 'node:assert/strict';
import type { Compiler, RspackOptions, StatsOptions } from '@rspack/core';

export default {
  context: import.meta.dirname,
  entry: { bundle0: './index.js', other: './index.js' },
  output: { filename: '[name].js' },
  experiments: { css: true },
  module: {
    rules: [
      { test: /\.css$/, type: 'css/module', generator: { exportsOnly: false } },
    ],
  },
  optimization: { concatenateModules: false, minimize: false },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.done.tap('StatsSizes', (stats) => {
          assert(
            !stats.hasErrors(),
            stats.toString({ all: false, errors: true }),
          );
          const options: StatsOptions = {
            all: false,
            modules: true,
            chunks: true,
            chunkModules: true,
            dependentModules: true,
          };
          const json = stats.toJson(options);
          const cssModule = json.modules?.find(
            (module) => module.moduleType === 'css/module',
          );
          assert(cssModule);
          assert(cssModule.sizes.css > cssModule.sizes.javascript);
          assert.deepEqual(Object.keys(cssModule.sizes), ['javascript', 'css']);

          const chunk = json.chunks?.find((chunk) =>
            chunk.names?.includes('bundle0'),
          );
          assert(chunk?.sizes);
          assert.deepEqual(Object.keys(chunk.sizes).slice(0, 2), [
            'css',
            'javascript',
          ]);

          const occurrences = (json.chunks ?? []).flatMap((chunk) =>
            (chunk.modules ?? []).filter(
              (module) => module.name === './index.js',
            ),
          );
          assert.equal(occurrences.length, 2);
          assert.deepEqual(occurrences[0].sizes, occurrences[1].sizes);
          assert.notStrictEqual(occurrences[0].sizes, occurrences[1].sizes);

          const compilation = stats.compilation;
          const normalized = compilation.createStatsOptions(options, {});
          const native = compilation.__internal_getInner().getStats();
          const raw = native.toJson(normalized);
          const packed = native.toJson(normalized, true);
          const packedSizes = packed.moduleData?.sizes;
          assert(packedSizes);
          assert.equal(packedSizes.totals.length, packed.modules?.length);
          const cssSnapshotIndex = packed.modules?.findIndex(
            (module) => module.moduleType === 'css/module',
          );
          assert(cssSnapshotIndex !== undefined && cssSnapshotIndex >= 0);
          assert.equal(packedSizes.totals[cssSnapshotIndex], cssModule.size);
          assert.equal(packed.modules?.[cssSnapshotIndex].sizes, undefined);
          const rawModule = raw.modules?.find(
            (module) => module.moduleType === 'css/module',
          );
          const rawChunk = raw.chunks?.find((chunk) =>
            chunk.names.includes('bundle0'),
          );
          assert(rawModule?.sizes);
          assert.deepEqual(rawModule.sizes, cssModule.sizes);
          assert.deepEqual(Object.keys(rawModule.sizes), ['javascript', 'css']);
          assert.deepEqual(rawChunk?.sizes, chunk.sizes);

          const factory = compilation.createStatsFactory(normalized);
          const rawSizes = { ['__proto__']: 2, javascript: 1 };
          const projected = factory.create(
            'chunk',
            { sizes: rawSizes },
            { compilation },
          );
          assert.deepEqual(projected.sizes, rawSizes);
          assert.notStrictEqual(projected.sizes, rawSizes);

          let hookSawCss = false;
          compilation.hooks.statsFactory.tap('InlineStatsSizes', (factory) => {
            factory.hooks.extract
              .for('module')
              .tap('InlineStatsSizes', (_output, module) => {
                if (module.moduleType !== 'css/module') return;
                assert.equal(module.size, cssModule.size);
                assert.deepEqual(module.sizes, cssModule.sizes);
                hookSawCss = true;
              });
          });
          assert.deepEqual(stats.toJson(options), json);
          assert(hookSawCss);
        });
      },
    },
  ],
} satisfies RspackOptions;
