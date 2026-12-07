import { defineConfig } from '@rspack/cli';

export default defineConfig(
  (['development', 'production'] as const).map((mode) =>
    defineConfig({
      mode,
      target: 'web',
      externals: {
        fs: 'node-commonjs fs',
        path: 'node-commonjs path',
      },
      node: { __dirname: false, __filename: false },
      module: {
        rules: [
          {
            oneOf: [
              {
                test: /no-scoping\.module\.css$/,
                type: 'css/module',
                parser: {
                  animation: false,
                  container: false,
                  customIdents: false,
                  dashedIdents: false,
                },
              },
              {
                test: /global\.css$/,
                type: 'css/global',
              },
              { test: /\.css$/, type: 'css/module' },
            ],
          },
        ],
      },
      optimization: { minimize: false },
    }),
  ),
);
