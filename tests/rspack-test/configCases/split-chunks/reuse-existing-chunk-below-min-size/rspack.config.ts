import { defineConfig, definePlugin } from '@rspack/cli';
import type { Chunk, Compilation, RspackOptions } from '@rspack/core';

function findModuleChunks(compilation: Compilation, suffix: string): Chunk[] {
  return Array.from(compilation.chunks).filter((chunk) =>
    Array.from(compilation.chunkGraph.getChunkModulesIterable(chunk)).some(
      (module) => module.identifier().replaceAll('\\', '/').endsWith(suffix),
    ),
  );
}

function createConfig(
  name: string,
  chunks: 'async' | 'all',
  reuseExistingChunk: boolean,
): RspackOptions {
  return {
    name,
    mode: 'production',
    target: 'web',
    output: {
      filename: `${name}-[name].js`,
      chunkFilename: `${name}-[name].js`,
    },
    optimization: {
      minimize: false,
      concatenateModules: false,
      splitChunks: {
        chunks,
        minSize: 20000,
        cacheGroups: reuseExistingChunk
          ? {}
          : {
              default: {
                reuseExistingChunk: false,
                minChunks: 2,
                priority: -20,
              },
              defaultVendors: {
                reuseExistingChunk: false,
                test: /[\\/]node_modules[\\/]/,
                priority: -10,
              },
            },
      },
    },
    plugins: [
      definePlugin(function () {
        this.hooks.compilation.tap(name, (compilation) => {
          compilation.hooks.afterSeal.tap(name, () => {
            const baseChunk = compilation.namedChunks.get('Base');
            const xmlChunk = compilation.namedChunks.get('Xml');
            const vendorSharedChunk =
              compilation.namedChunks.get('VendorShared');
            const vendorSoloChunk = compilation.namedChunks.get('VendorSolo');

            expect(baseChunk).toBeDefined();
            expect(xmlChunk).toBeDefined();
            expect(vendorSharedChunk).toBeDefined();
            expect(vendorSoloChunk).toBeDefined();

            const baseChunks = findModuleChunks(compilation, '/base.js');
            const xmlChunks = findModuleChunks(compilation, '/xml.js');
            const vendorSharedChunks = findModuleChunks(
              compilation,
              '/node_modules/pkg/shared.js',
            );
            const unreusableChunks = findModuleChunks(
              compilation,
              '/unreusable.js',
            );

            // Unreusable module (< minSize, no standalone chunk) must still obey minSize
            expect(unreusableChunks).toHaveLength(2);

            // Unshared solo vendor chunk (< minSize, chunks.len == 1) must not be touched
            expect(Array.from(vendorSoloChunk!.idNameHints)).not.toContain(
              'vendors',
            );

            if (reuseExistingChunk) {
              expect(baseChunks).toEqual([baseChunk]);
              expect(xmlChunks).toEqual([xmlChunk]);
              expect(vendorSharedChunks).toEqual([vendorSharedChunk]);
            } else {
              expect(baseChunks).toHaveLength(4);
              expect(xmlChunks).toHaveLength(3);
              expect(vendorSharedChunks).toHaveLength(3);
            }
          });
        });
      }),
    ],
  };
}

function createMixedRetryConfig(): RspackOptions {
  const name = 'mixed-min-remaining-retry';
  return {
    name,
    mode: 'production',
    target: 'web',
    entry: './mixed-entry.js',
    output: {
      filename: `${name}-[name].js`,
      chunkFilename: `${name}-[name].js`,
      cssFilename: `${name}-[name].css`,
      cssChunkFilename: `${name}-[name].css`,
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
        },
      ],
    },
    optimization: {
      minimize: false,
      concatenateModules: false,
      splitChunks: {
        chunks: 'async',
        minSize: 500,
        minRemainingSize: 300,
        enforceSizeThreshold: 0,
        cacheGroups: {
          default: false,
          sharedMixed: {
            test: /(?:mixed\.js|tiny\.css)$/,
            minChunks: 1,
            reuseExistingChunk: true,
          },
        },
      },
    },
    plugins: [
      definePlugin(function () {
        this.hooks.compilation.tap(name, (compilation) => {
          compilation.hooks.afterSeal.tap(name, () => {
            // Only main + MixedReuse + MixedConsumer should exist; no extra tiny CSS chunk may be created
            expect(compilation.chunks.size).toBe(3);
            const tinyCssChunks = findModuleChunks(compilation, '/tiny.css');
            expect(tinyCssChunks).toHaveLength(2);
          });
        });
      }),
    ],
  };
}

export default defineConfig([
  createConfig('async-reuse', 'async', true),
  createConfig('all-reuse', 'all', true),
  createConfig('no-reuse', 'async', false),
  createMixedRetryConfig(),
]);
