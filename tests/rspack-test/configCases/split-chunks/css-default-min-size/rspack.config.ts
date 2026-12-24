import { defineConfig, definePlugin } from '@rspack/cli';
import {
  type Compilation,
  type Configuration,
  CssExtractRspackPlugin,
  type Module,
  type OptimizationSplitChunksOptions,
} from '@rspack/core';

type ExpectedBehavior = 'both-deduped' | 'plain-only-deduped' | 'none-deduped';

interface CaseOptions {
  mode?: 'production' | 'development';
  extract?: boolean;
  extraPlainCssEntry?: boolean;
  splitChunks?: OptimizationSplitChunksOptions;
  mutateInPlugin?:
    | 'assign-same-default'
    | 'replace-object'
    | 'replace-frozen-and-detached-write'
    | 'replace-fresh-explicit'
    | 'replace-then-assign-same-default'
    | 'replace-optimization';
  expected: ExpectedBehavior;
}

function countChunksContainingModule(
  compilation: Compilation,
  predicate: (mod: Module) => boolean,
): number {
  let count = 0;
  for (const chunk of compilation.chunks) {
    const modules = compilation.chunkGraph.getChunkModulesIterable(chunk);
    for (const mod of modules) {
      if (predicate(mod)) {
        count += 1;
        break;
      }
    }
  }
  return count;
}

function createConfig(
  name: string,
  {
    mode = 'production',
    extract = false,
    extraPlainCssEntry = false,
    splitChunks,
    mutateInPlugin,
    expected,
  }: CaseOptions,
): Configuration {
  const expectedDefaultMinSize = mode === 'production' ? 20000 : 10000;

  return defineConfig({
    name,
    mode,
    target: 'node',
    entry: extraPlainCssEntry
      ? {
          main: './index.js',
          extra: './extra-plain-css.js',
        }
      : './index.js',
    output: {
      filename: `${name}-[name].js`,
      chunkFilename: `${name}-[id].js`,
      cssFilename: `${name}-[name].css`,
      cssChunkFilename: `${name}-[id].css`,
    },
    experiments: {
      css: !extract,
    },
    module: {
      ...(extract
        ? {}
        : {
            generator: {
              'css/auto': {
                exportsOnly: false,
              },
            },
          }),
      rules: [
        extract
          ? {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [CssExtractRspackPlugin.loader, 'css-loader'],
            }
          : {
              test: /\.css$/,
              type: 'css/auto',
            },
        {
          test: /\.svg$/,
          type: 'asset/resource',
        },
      ],
    },
    optimization: {
      minimize: false,
      concatenateModules: false,
      chunkIds: 'named',
      ...(splitChunks ? { splitChunks } : {}),
    },
    plugins: [
      ...(extract
        ? [
            new CssExtractRspackPlugin({
              filename: `${name}-[name].css`,
              chunkFilename: `${name}-[id].css`,
            }),
          ]
        : []),
      definePlugin((compiler) => {
        compiler.hooks.afterEnvironment.tap(
          'InspectOrMutateSplitChunks',
          () => {
            const sc = compiler.options.optimization.splitChunks;
            expect(sc).toBeTruthy();
            if (!sc) return;

            if (splitChunks?.minSize === undefined) {
              expect(sc.minSize).toBe(expectedDefaultMinSize);
            }

            if (mutateInPlugin === 'assign-same-default') {
              sc.minSize = expectedDefaultMinSize;
            } else if (mutateInPlugin === 'replace-object') {
              compiler.options.optimization.splitChunks = {
                ...sc,
                automaticNameDelimiter: '~',
              };
            } else if (mutateInPlugin === 'replace-frozen-and-detached-write') {
              const detached = sc;
              compiler.options.optimization.splitChunks = Object.freeze({
                ...sc,
              });
              detached.minSize = 50000;
            } else if (mutateInPlugin === 'replace-fresh-explicit') {
              compiler.options.optimization.splitChunks = {
                minSize: expectedDefaultMinSize,
                defaultSizeTypes: sc.defaultSizeTypes,
                cacheGroups: sc.cacheGroups,
              };
            } else if (mutateInPlugin === 'replace-then-assign-same-default') {
              compiler.options.optimization.splitChunks = {
                ...sc,
              };
              compiler.options.optimization.splitChunks.minSize =
                expectedDefaultMinSize;
            } else if (mutateInPlugin === 'replace-optimization') {
              compiler.options.optimization = {
                ...compiler.options.optimization,
                minimize: false,
              };
            }
          },
        );
        compiler.hooks.done.tap('AssertCssChunks', (stats) => {
          const { compilation } = stats;
          expect(compilation.errors.map((e) => e.message)).toEqual([]);
          const assets = compilation.getAssets().map((a) => a.name);
          const cssAssets = assets.filter((a) => a.endsWith('.css'));
          const jsAssets = assets.filter((a) => a.endsWith('.js'));

          // Small pure-JS module and asset/resource JS stub must stay in both route chunks (never split)
          expect(
            countChunksContainingModule(compilation, (m) =>
              Boolean(m.nameForCondition()?.endsWith('shared-small.js')),
            ),
          ).toBe(2);
          expect(
            countChunksContainingModule(compilation, (m) =>
              Boolean(m.nameForCondition()?.endsWith('shared.svg')),
            ),
          ).toBe(2);

          const countCssModuleChunks = (suffix: string) =>
            countChunksContainingModule(compilation, (m) =>
              extract
                ? m.type === 'css/mini-extract' &&
                  m.identifier().includes(suffix)
                : Boolean(m.nameForCondition()?.endsWith(suffix)),
            );

          if (expected === 'both-deduped') {
            expect(countCssModuleChunks('shared.css')).toBe(1);
            expect(countCssModuleChunks('shared.module.css')).toBe(1);
            expect(cssAssets.length).toBe(1);
            expect(jsAssets.length).toBe(extract ? 3 : 4);
          } else if (expected === 'plain-only-deduped') {
            expect(countCssModuleChunks('shared.css')).toBe(1);
            expect(countCssModuleChunks('shared.module.css')).toBe(2);
            // 1 shared CSS chunk for shared.css + 2 route CSS chunks for shared.module.css
            expect(cssAssets.length).toBe(3);
            expect(jsAssets.length).toBe(extraPlainCssEntry ? 4 : 3);
          } else {
            expect(countCssModuleChunks('shared.css')).toBe(2);
            expect(countCssModuleChunks('shared.module.css')).toBe(2);
            expect(cssAssets.length).toBe(2);
            expect(jsAssets.length).toBe(3);
          }
        });
      }),
    ],
  });
}

export default [
  createConfig('native-default', { expected: 'both-deduped' }),
  createConfig('native-dev-default', {
    mode: 'development',
    splitChunks: {
      cacheGroups: {
        default: {
          minChunks: 2,
          reuseExistingChunk: true,
        },
      },
    },
    expected: 'both-deduped',
  }),
  createConfig('native-explicit', {
    splitChunks: { minSize: 20000 },
    expected: 'none-deduped',
  }),
  createConfig('native-plugin-same-value', {
    mutateInPlugin: 'assign-same-default',
    expected: 'none-deduped',
  }),
  createConfig('native-plugin-replace-object', {
    mutateInPlugin: 'replace-object',
    expected: 'both-deduped',
  }),
  createConfig('native-plugin-replace-frozen-and-detached', {
    mutateInPlugin: 'replace-frozen-and-detached-write',
    expected: 'both-deduped',
  }),
  createConfig('native-plugin-replace-fresh-explicit', {
    mutateInPlugin: 'replace-fresh-explicit',
    expected: 'none-deduped',
  }),
  createConfig('native-plugin-replace-then-same-value', {
    mutateInPlugin: 'replace-then-assign-same-default',
    expected: 'none-deduped',
  }),
  createConfig('native-plugin-replace-optimization', {
    mutateInPlugin: 'replace-optimization',
    expected: 'both-deduped',
  }),
  createConfig('native-explicit-object-threshold', {
    splitChunks: { minSize: { javascript: 20000, css: 1 } },
    expected: 'plain-only-deduped',
  }),
  createConfig('native-cache-group-explicit', {
    splitChunks: {
      cacheGroups: {
        default: {
          minChunks: 2,
          minSize: { javascript: 20000, css: 1 },
        },
      },
    },
    expected: 'plain-only-deduped',
  }),
  createConfig('native-min-size-reduction', {
    splitChunks: { minSizeReduction: { javascript: 100 } },
    expected: 'plain-only-deduped',
  }),
  createConfig('native-named-group-min-size-reduction', {
    extraPlainCssEntry: true,
    splitChunks: {
      cacheGroups: {
        default: false,
        defaultVendors: false,
        styles: {
          name: 'styles',
          test: /\.css$/,
          chunks: 'all',
          minChunks: 2,
          minSizeReduction: { javascript: 100 },
        },
      },
    },
    expected: 'plain-only-deduped',
  }),
  createConfig('native-exclude-css-size-type', {
    splitChunks: { defaultSizeTypes: ['javascript', 'unknown'] },
    expected: 'plain-only-deduped',
  }),
  createConfig('extract-default', {
    extract: true,
    expected: 'both-deduped',
  }),
  createConfig('extract-plugin-replace-object', {
    extract: true,
    mutateInPlugin: 'replace-object',
    expected: 'both-deduped',
  }),
  createConfig('extract-explicit', {
    extract: true,
    splitChunks: { minSize: 20000 },
    expected: 'none-deduped',
  }),
];
