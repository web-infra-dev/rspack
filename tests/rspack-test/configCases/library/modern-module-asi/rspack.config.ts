import { defineConfig } from '@rspack/cli';

export default [
  ...[false, true].map((minimize, index) =>
    defineConfig({
      mode: 'production',
      entry: {
        main: './index.js',
        jsonParse: './json-parse.js',
        array: './array.js',
        javascript: './javascript.js',
        conditional: './conditional.js',
        loop: './loop.js',
      },
      output: {
        filename: `[name]${index}.mjs`,
        module: true,
        library: { type: 'modern-module' },
      },
      optimization: { minimize, runtimeChunk: false },
    }),
  ),
  // Without side effects analysis the module that only has a directive stays in the bundle.
  defineConfig({
    mode: 'none',
    entry: { directive: './directive.js' },
    output: {
      filename: '[name]2.mjs',
      module: true,
      library: { type: 'modern-module' },
    },
    optimization: {
      concatenateModules: true,
      usedExports: true,
      sideEffects: false,
    },
  }),
];
