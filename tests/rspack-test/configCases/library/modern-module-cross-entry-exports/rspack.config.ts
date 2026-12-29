import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default [true, false].map((concatenateModules, index) => {
  const prefix = `c${index}-`;
  return defineConfig({
    mode: 'production',
    target: 'node',
    entry: {
      reexportConsumer: './reexport-consumer.mjs',
      main: './main.mjs',
      api: './api.mjs',
      defaultEntry: './default-entry.mjs',
      plainEntry: './plain-entry.mjs',
      cycleA: './cycle-a.mjs',
      cycleB: './cycle-b.mjs',
      verify: './verify.mjs',
    },
    output: {
      filename: `${prefix}[name].mjs`,
      chunkFilename: `${prefix}[id].mjs`,
      library: {
        type: 'modern-module',
      },
    },
    optimization: {
      concatenateModules,
      runtimeChunk: false,
    },
    plugins: [
      new DefinePlugin({
        __PREFIX__: JSON.stringify(prefix),
      }),
    ],
  });
});
