import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  target: 'web',
  output: {
    chunkFilename: 'chunks/[id].js',
    cssChunkFilename: 'chunks/[id].css',
    assetModuleFilename: 'assets/[name][ext]',
    publicPath: 'https://test.cases/path/',
  },
  resolve: {
    byDependency: {
      'bundle-url': {
        extensions: ['.js', '.txt'],
        preferRelative: true,
      },
    },
  },
  module: {
    parser: {
      javascript: {
        urlBundle: true,
      },
    },
  },
});
