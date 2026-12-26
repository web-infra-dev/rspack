import type { Compiler, Configuration } from '@rspack/core';

interface Scenario {
  id: string;
  entry: string;
  groupName: string;
  splitChunks?: Configuration['optimization'] extends infer O
    ? O extends { splitChunks?: infer S }
      ? S
      : never
    : never;
  expectedOrder: string[];
  expectedCssAssetCount?: number | { min: number };
}

// Verifies that single-stylesheet CSS @import cascade order is preserved across
// all splitChunks strategies for Rspack builtin CSS:
//   @import "./tailwind.css";
//   @import "ui-lib/library.css"; (or "./library.css")
//   @import "./theme.css";
//   .marker-app { ... }
// Source order is always: tailwind -> library -> theme -> app.
const scenarios: Scenario[] = [
  {
    id: 'no-split-chunks',
    entry: './index.js',
    groupName: 'main',
    splitChunks: false,
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: 1,
  },
  {
    id: 'default-async-vendor',
    entry: './async-vendor.js',
    groupName: 'pageA',
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: 3,
  },
  {
    id: 'chunks-all-initial',
    entry: './index.js',
    groupName: 'main',
    splitChunks: { chunks: 'all' },
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: 3,
  },
  {
    id: 'default-async-shared-local',
    entry: './async-shared.js',
    groupName: 'pageA',
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: 3,
  },
  {
    id: 'custom-cache-groups-priority',
    entry: './index.js',
    groupName: 'main',
    splitChunks: {
      chunks: 'all',
      cacheGroups: {
        theme: {
          test: /theme\.css$/,
          name: 'theme',
          priority: 30,
          enforce: true,
        },
        library: {
          test: /library\.css$/,
          name: 'library',
          priority: 20,
          enforce: true,
        },
      },
    },
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: 4,
  },
  {
    id: 'max-size',
    entry: './index.js',
    groupName: 'main',
    splitChunks: {
      chunks: 'all',
      minSize: 1000,
      maxSize: 15000,
      cacheGroups: {
        defaultVendors: false,
      },
    },
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: { min: 3 },
  },
  {
    id: 'async-small-sandwich-inline',
    entry: './async-small-sandwich.js',
    groupName: 'pageA',
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    // Small sandwiched shared CSS (< 20KB) falls back to inlining in pageA (0 extra requests).
    expectedCssAssetCount: 1,
  },
  {
    id: 'async-prefix-shared-small',
    entry: './async-prefix-small.js',
    groupName: 'pageA',
    expectedOrder: ['library', 'theme', 'app'],
    // Prefix-shared CSS requires no bisection, so it is still extracted as a shared chunk.
    expectedCssAssetCount: 2,
  },
  {
    id: 'async-reverse-order-dom',
    entry: './async-reverse.js',
    groupName: 'pageA',
    expectedOrder: ['tailwind', 'library', 'theme', 'app'],
    expectedCssAssetCount: 3,
  },
];

function createConfig(scenario: Scenario): Configuration {
  const name = `builtin-${scenario.id}`;

  return {
    name,
    mode: 'production',
    target: 'web',
    entry: scenario.entry,
    output: {
      filename: `${name}-[name].js`,
      chunkFilename: `${name}-[name].js`,
      cssFilename: `${name}-[name].css`,
      cssChunkFilename: `${name}-[name].css`,
    },
    module: {
      rules: [
        {
          test: /(?:index|page-vendor)\.js$/,
          enforce: 'pre',
          loader: './pad-loader.js',
          options: { kind: 'js' },
        },
        {
          test: /\.css$/,
          type: 'css',
          use: [{ loader: './pad-loader.js', options: { kind: 'css' } }],
        },
      ],
    },
    optimization: {
      minimize: false,
      concatenateModules: false,
      usedExports: false,
      sideEffects: false,
      ...(scenario.splitChunks !== undefined
        ? { splitChunks: scenario.splitChunks }
        : {}),
    },
    plugins: [
      function (this: Compiler) {
        this.hooks.done.tap(name, (stats) => {
          const json = stats.toJson({
            all: false,
            errors: true,
            warnings: true,
            entrypoints: true,
            chunkGroups: true,
          });
          expect(json.errors).toEqual([]);
          expect(json.warnings).toEqual([]);

          const group =
            json.entrypoints?.[scenario.groupName] ??
            json.namedChunkGroups?.[scenario.groupName];
          expect(group).toBeDefined();

          const cssAssets = (group?.assets ?? [])
            .map((asset) => asset.name)
            .filter((file) => file.endsWith('.css'));

          if (typeof scenario.expectedCssAssetCount === 'number') {
            expect(`${name} cssAssets=${cssAssets.length}`).toBe(
              `${name} cssAssets=${scenario.expectedCssAssetCount}`,
            );
          } else if (scenario.expectedCssAssetCount) {
            expect(cssAssets.length).toBeGreaterThanOrEqual(
              scenario.expectedCssAssetCount.min,
            );
          }

          const actualOrder = cssAssets.flatMap((file) => {
            const source = stats.compilation
              .getAsset(file)
              ?.source.source()
              .toString();
            expect(source).toBeDefined();
            return Array.from(
              source!.matchAll(/\.marker-(\w+)/g),
              (match) => match[1],
            );
          });

          expect(`${name}: ${actualOrder.join(' -> ')}`).toBe(
            `${name}: ${scenario.expectedOrder.join(' -> ')}`,
          );
        });
      },
    ],
  };
}

export default scenarios.map((scenario) => createConfig(scenario));
