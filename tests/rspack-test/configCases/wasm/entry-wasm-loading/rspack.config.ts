import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  entry: {
    a: './a.js',
    b: {
      import: './b.js',
      wasmLoading: 'fetch',
    },
  },
  module: {
    rules: [
      {
        test: /\.wat$/,
        loader: 'wast-loader',
        type: 'webassembly/async',
      },
    ],
  },
  output: {
    filename: '[name].js',
    webassemblyModuleFilename: '[id].[hash].wasm',
  },
  experiments: {
    asyncWebAssembly: true,
  },
});
