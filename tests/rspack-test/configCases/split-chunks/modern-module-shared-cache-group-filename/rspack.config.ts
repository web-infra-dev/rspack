import { defineConfig, definePlugin } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

function sharedChunk(
  index: number,
  secondFilename: string | undefined,
  secondPriority: number,
  expected: string,
): Configuration {
  const name = `shared-${index}`;
  return {
    entry: './index.js',
    output: {
      filename: `[name]-${index}.js`,
      module: true,
      library: { type: 'modern-module' },
    },
    optimization: {
      minimize: false,
      splitChunks: {
        chunks: 'all',
        minSize: 0,
        cacheGroups: {
          default: false,
          defaultVendors: false,
          a: { test: /a\.js$/, name, filename: 'vendors/[name].js' },
          b: {
            test: /b\.js$/,
            name: () => name,
            filename: secondFilename,
            priority: secondPriority,
          },
        },
      },
    },
    plugins: [
      definePlugin(function () {
        this.hooks.done.tap('CheckSharedFilename', ({ compilation }) => {
          expect([...compilation.namedChunks.get(name)!.files]).toEqual([
            `${expected}/${name}.js`,
          ]);
        });
      }),
    ],
  };
}

export default defineConfig([
  sharedChunk(0, undefined, 10, 'vendors'),
  sharedChunk(1, 'other/[name].js', 10, 'other'),
  sharedChunk(2, 'other/[name].js', 0, 'vendors'),
]);
