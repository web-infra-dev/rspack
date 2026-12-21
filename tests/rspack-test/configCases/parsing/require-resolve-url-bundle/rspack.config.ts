import { defineConfig } from '@rspack/cli';

export default defineConfig([
  {
    name: 'default',
    mode: 'production',
    target: 'web',
    externals: {
      'node:module': 'commonjs node:module',
    },
    output: {
      filename: 'default/[name].js',
      chunkFilename: 'default/chunks/[name].js',
      cssFilename: 'default/[name].css',
      cssChunkFilename: 'default/chunks/[name].css',
      assetModuleFilename: 'default/assets/[name][ext]',
      publicPath: 'https://test.cases/path/',
    },
    resolve: {
      alias: {
        ignored: false,
      },
    },
    module: {
      parser: {
        javascript: {
          requireResolve: 'url-bundle',
          commonjsMagicComments: true,
          createRequire: true,
        },
      },
      rules: [
        {
          test: /\.css$/,
          type: 'css',
        },
      ],
    },
    optimization: {
      minimize: false,
      usedExports: true,
      innerGraph: true,
      sideEffects: true,
      splitChunks: {
        chunks: 'all',
        minSize: 0,
        cacheGroups: {
          shared: {
            test: /shared-value\.js$/,
            name: 'shared-value',
            enforce: true,
          },
        },
      },
    },
  },
  {
    name: 'relative',
    mode: 'production',
    target: 'web',
    entry: './entry-modes.js',
    output: {
      filename: 'relative/[name].js',
      chunkFilename: 'relative/chunks/[name].js',
      cssFilename: 'relative/[name].css',
      cssChunkFilename: 'relative/chunks/[name].css',
      assetModuleFilename: 'relative/assets/[name][ext]',
      publicPath: '',
    },
    module: {
      parser: {
        javascript: {
          requireResolve: 'url-bundle',
          url: 'relative',
        },
      },
      rules: [
        {
          test: /\.css$/,
          type: 'css',
        },
      ],
    },
    optimization: {
      minimize: false,
    },
  },
  {
    name: 'new-url-relative',
    mode: 'production',
    target: 'web',
    entry: './entry-modes.js',
    output: {
      module: true,
      chunkFormat: 'module',
      filename: 'static/[name].mjs',
      chunkFilename: 'static/chunks/[name].mjs',
      cssFilename: 'static/[name].css',
      cssChunkFilename: 'static/chunks/[name].css',
      assetModuleFilename: 'static/assets/[name][ext]',
      publicPath: 'auto',
    },
    module: {
      parser: {
        javascript: {
          requireResolve: 'url-bundle',
          url: 'new-url-relative',
        },
      },
      rules: [
        {
          test: /\.css$/,
          type: 'css',
        },
      ],
    },
    optimization: {
      minimize: false,
    },
  },
]);
