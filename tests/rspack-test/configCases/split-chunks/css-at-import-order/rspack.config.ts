import {
  type Compiler,
  type Configuration,
  CssExtractRspackPlugin,
} from '@rspack/core';

type CssMode = 'builtin' | 'extract';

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
}

// Reproduces how current splitChunks configurations reorder CSS @imports inside
// a single stylesheet:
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
  },
  {
    id: 'default-async-vendor',
    entry: './async-vendor.js',
    groupName: 'pageA',
    expectedOrder: ['library', 'tailwind', 'theme', 'app'],
  },
  {
    id: 'chunks-all-initial',
    entry: './index.js',
    groupName: 'main',
    splitChunks: { chunks: 'all' },
    expectedOrder: ['library', 'tailwind', 'theme', 'app'],
  },
  {
    id: 'default-async-shared-local',
    entry: './async-shared.js',
    groupName: 'pageA',
    expectedOrder: ['library', 'tailwind', 'theme', 'app'],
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
    expectedOrder: ['theme', 'library', 'tailwind', 'app'],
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
    // maxSize splits modules in alphabetical path order:
    // ./app.css < ./node_modules/ui-lib/library.css < ./tailwind.css < ./theme.css
    expectedOrder: ['app', 'library', 'tailwind', 'theme'],
  },
];

function createConfig(mode: CssMode, scenario: Scenario): Configuration {
  const name = `${mode}-${scenario.id}`;
  const isExtract = mode === 'extract';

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
        isExtract
          ? {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [
                CssExtractRspackPlugin.loader,
                { loader: 'css-loader', options: { importLoaders: 1 } },
                { loader: './pad-loader.js', options: { kind: 'css' } },
              ],
            }
          : {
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
      ...(isExtract
        ? [
            new CssExtractRspackPlugin({
              filename: `${name}-[name].css`,
              chunkFilename: `${name}-[name].css`,
            }),
          ]
        : []),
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

export default [
  ...scenarios.map((scenario) => createConfig('builtin', scenario)),
  ...scenarios.map((scenario) => createConfig('extract', scenario)),
];
