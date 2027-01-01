import { defineConfig, definePlugin } from '@rspack/cli';
import type {
  Configuration,
  OptimizationSplitChunksCacheGroupTestFn,
} from '@rspack/core';

type Variant =
  | 'normal'
  | 'callback'
  | 'mixed'
  | 'mutate-usage'
  | 'mutate-usage-sibling'
  | 'no-eligible-partitions'
  | 'pruned-bootstrap'
  | 'pruned-helper'
  | 'protected-bootstrap'
  | 'protected-same-priority';

function createConfig(
  index: number,
  dedupDepth: number,
  concatenateModules: boolean,
  variant: Variant = 'normal',
): Configuration {
  const prunedHelper = variant === 'pruned-helper';
  const prunedBootstrap = variant === 'pruned-bootstrap';
  const noEligiblePartitions = variant === 'no-eligible-partitions';
  const mutateFromSibling =
    variant === 'mutate-usage-sibling' || noEligiblePartitions;
  const protectedSamePriority = variant === 'protected-same-priority';
  const protectedBootstrap =
    variant === 'protected-bootstrap' || protectedSamePriority;
  const helperCombinations: string[] = [];
  const modules = /[\\/]modules[\\/]/;
  let usageChanged = false;
  const mutateUsage: OptimizationSplitChunksCacheGroupTestFn = (
    module,
    { moduleGraph },
  ) => {
    const file = module.nameForCondition();
    if (!file || !modules.test(file)) return false;
    if (file.endsWith('singleton.js')) {
      // Only page1 and page2 have identical usage before this priority runs.
      // Reading usage after this callback would leave no pair for minChunks: 2.
      usageChanged = moduleGraph
        .getExportsInfo(module)
        .setUsedInUnknownWay('page1');
    }
    return variant === 'mutate-usage';
  };
  return {
    mode: 'production',
    target: 'web',
    entry: {
      bootstrap: './bootstrap',
      page1: prunedHelper ? './track-only' : './page',
      page2: prunedHelper ? './track-only' : './page',
      ...(prunedHelper ? { extra1: './extra', extra2: './extra' } : {}),
      // Four selected chunks make the protected group win before common at the same priority.
      ...(protectedSamePriority
        ? {
            protected1: './bootstrap',
            protected2: './bootstrap',
            protected3: './bootstrap',
          }
        : {}),
    },
    output: {
      filename: `[name]-${index}.js`,
    },
    optimization: {
      concatenateModules,
      splitChunks: {
        dedupDepth,
        minSize: 0,
        cacheGroups: {
          default: false,
          defaultVendors: false,
          prelude: {
            test: /[\\/]prelude\.js$/,
            chunks: prunedHelper ? /^extra/ : /^bootstrap$/,
            name: 'prelude',
            minChunks: 1,
            priority: 100,
          },
          protected: protectedBootstrap && {
            test: /[\\/]singleton\.js$/,
            chunks: protectedSamePriority
              ? /^(bootstrap|protected)/
              : /^bootstrap$/,
            name: 'bootstrap',
            minChunks: 1,
            priority: protectedSamePriority ? 0 : 50,
          },
          // A callback in a different group can change the same module's usage
          // even if it never matches and doesn't use export-based splitting.
          sibling: mutateFromSibling && {
            test: mutateUsage,
            usedExports: false,
          },
          common: {
            test: variant === 'mutate-usage' ? mutateUsage : modules,
            usedExports: true,
            chunks: protectedSamePriority ? /^(bootstrap|page)/ : 'all',
            name: variant === 'callback' ? () => 'common' : 'common',
            // At three, neither singleton partition (1 + 2) qualifies. The
            // helper has one usage partition spanning all three entries.
            minChunks: noEligiblePartitions ? 3 : 2,
            maxInitialRequests: prunedHelper || prunedBootstrap ? 2 : Infinity,
          },
          // At the same priority, the callback still needs both the helper's
          // original and the subset from the singleton's page usage partition.
          observe: variant === 'mixed' && {
            test: /[\\/]helper\.js$/,
            chunks: 'all',
            minChunks: 2,
            minSize: 1_000_000,
            name(_module, chunks) {
              helperCombinations.push(
                chunks
                  .map((chunk) => chunk.name)
                  .sort()
                  .join(','),
              );
              return 'observe';
            },
          },
        },
      },
    },
    plugins: [
      definePlugin(function () {
        this.hooks.compilation.tap('CheckNamedSources', (compilation) => {
          helperCombinations.length = 0;
          usageChanged = false;
          // Check before concatenation so scope hoisting cannot hide a duplicate.
          compilation.hooks.optimizeTree.tap('CheckNamedSources', (chunks) => {
            if (variant === 'mutate-usage' || mutateFromSibling) {
              expect(usageChanged).toBe(true);
            }
            if (variant === 'mixed') {
              expect(helperCombinations.sort()).toEqual([
                'bootstrap,page1,page2',
                'page1,page2',
              ]);
            }
            const placements = (file: string) =>
              Array.from(chunks)
                .filter((chunk) =>
                  Array.from(
                    compilation.chunkGraph.getChunkModulesIterable(chunk),
                  ).some((module) =>
                    module
                      .identifier()
                      .replaceAll('\\', '/')
                      .endsWith(`/${file}.js`),
                  ),
                )
                .map((chunk) => chunk.name)
                .sort();
            if (noEligiblePartitions) {
              expect(placements('singleton')).toEqual([
                'bootstrap',
                'page1',
                'page2',
              ]);
              expect(placements('helper')).toEqual(['common']);
              return;
            }
            expect(placements('singleton')).toEqual(
              prunedHelper
                ? ['bootstrap', 'common', 'extra1', 'extra2']
                : prunedBootstrap || protectedBootstrap
                  ? ['bootstrap', 'common']
                  : ['common'],
            );
            expect(placements('helper')).toEqual(
              protectedSamePriority
                ? ['common', 'protected1', 'protected2', 'protected3']
                : prunedHelper
                  ? ['bootstrap', 'extra1', 'extra2']
                  : prunedBootstrap
                    ? ['bootstrap', 'common']
                    : ['common'],
            );
          });
        });
      }),
    ],
  };
}

export default defineConfig([
  createConfig(0, 0, false),
  createConfig(1, 0, true),
  createConfig(2, 3, false),
  createConfig(3, 3, true),
  createConfig(4, 1, true, 'callback'),
  createConfig(5, 1, false, 'pruned-bootstrap'),
  createConfig(6, 1, false, 'pruned-helper'),
  createConfig(7, 1, false, 'protected-bootstrap'),
  createConfig(8, 1, false, 'protected-same-priority'),
  createConfig(9, 1, false, 'mixed'),
  createConfig(10, 1, false, 'mutate-usage'),
  createConfig(11, 1, false, 'mutate-usage-sibling'),
  createConfig(12, 1, false, 'no-eligible-partitions'),
]);
