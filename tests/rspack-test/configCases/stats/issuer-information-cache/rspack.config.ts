import assert from 'node:assert/strict';
import path from 'node:path';
import type { Compiler, RspackOptions, StatsOptions } from '@rspack/core';

export default {
  context: import.meta.dirname,
  entry: { bundle0: './index.js' },
  output: { filename: '[name].js' },
  module: { rules: [{ test: /parent\.js$/, use: ['./issuer-loader.cjs'] }] },
  optimization: { concatenateModules: false, minimize: false },
  plugins: [
    {
      apply(compiler: Compiler) {
        let isWarm = false;
        compiler.hooks.thisCompilation.tap(
          'IssuerInformationCacheContract',
          (compilation) => {
            isWarm = false;
            compilation.hooks.stillValidModule.tap(
              'IssuerInformationCacheContract',
              (module) => {
                if (
                  module.nameForCondition() ===
                  path.join(compiler.context, 'parent.js')
                ) {
                  isWarm = true;
                }
              },
            );
          },
        );
        compiler.hooks.done.tap('IssuerInformationCacheContract', (stats) => {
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
            orphanModules: true,
            cachedModules: true,
            reasons: true,
            ids: true,
          };
          const variants = [options, { ...options, ids: false }];
          const defaultStats = variants.map((options) => stats.toJson(options));
          const expected = defaultStats.map((result) => JSON.stringify(result));
          const firstModules = defaultStats[0].modules!.filter(
            (module) => module.name === './first.js',
          );
          // A restored parent skips its loader's importModule call, so the
          // fresh compiler only has the normal graph.
          assert.equal(
            firstModules.length,
            isWarm ? 1 : 2,
            'expected both graphs unless parent was restored from cache',
          );
          const bundled = defaultStats[0].modules!.filter(
            (module) => !module.buildTimeExecuted,
          );
          const parent = bundled.find(
            (module) => module.name === './parent.js',
          );
          assert(parent?.identifier);
          for (const name of ['./first.js', './second.js']) {
            const target = bundled.find((module) => module.name === name);
            assert(
              target?.reasons?.some(
                (reason) =>
                  reason.moduleIdentifier === parent.identifier &&
                  reason.moduleName === parent.name &&
                  reason.moduleId === parent.id,
              ),
              `expected a reason from parent.js in ${name}`,
            );
          }
          let sharedIssuerRecords = 0;
          stats.compilation.hooks.statsFactory.tap(
            'IssuerInformationCacheContract',
            (factory) => {
              const names = new Map<string, string>();
              factory.hooks.extract
                .for('module$visible')
                .tap(
                  'IssuerInformationCacheContract',
                  (_object, { issuerPath }) => {
                    if (!issuerPath) return;
                    for (const descriptor of issuerPath) {
                      if (names.has(descriptor.identifier)) {
                        assert.equal(
                          descriptor.name,
                          names.get(descriptor.identifier),
                        );
                        sharedIssuerRecords++;
                      } else {
                        names.set(descriptor.identifier, descriptor.name);
                      }
                    }
                  },
                );
            },
          );
          for (let index = 0; index < variants.length; index++) {
            assert.equal(
              JSON.stringify(stats.toJson(variants[index])),
              expected[index],
            );
          }
          assert(
            sharedIssuerRecords >= 4,
            'expected the same issuer in multiple module paths',
          );
        });
      },
    },
  ],
} satisfies RspackOptions;
