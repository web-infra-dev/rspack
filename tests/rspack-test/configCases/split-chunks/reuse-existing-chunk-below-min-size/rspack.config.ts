import { defineConfig, definePlugin } from '@rspack/cli';
import type { Chunk, Compilation } from '@rspack/core';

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
) {
  return defineConfig({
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
  });
}

export default defineConfig([
  createConfig('async-reuse', 'async', true),
  createConfig('all-reuse', 'all', true),
  createConfig('no-reuse', 'async', false),
]);
