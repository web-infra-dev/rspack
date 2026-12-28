import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  devtool: 'source-map',
  node: {
    __filename: false,
  },
  output: {
    devtoolModuleFilenameTemplate: '[resource-path]',
  },
  module: {
    rules: [
      {
        // Like vue-loader@15, whose sources are relative to the project.
        test: /project-relative\.js$/,
        use: [
          'builtin:swc-loader',
          { loader: './loader.mjs', options: { sourceRoot: 'components' } },
        ],
      },
      {
        // Like svelte-loader, whose sources only contain the file name.
        test: /file-name\.js$/,
        use: ['builtin:swc-loader', { loader: './loader.mjs' }],
      },
      {
        // Without an earlier loader, all queries of a file share one source.
        test: /plain\.js$/,
        use: ['builtin:swc-loader'],
      },
    ],
  },
});
