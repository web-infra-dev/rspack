import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  target: 'web',
  entry: {
    index: './index.ts',
  },
  resolve: {
    extensions: ['.ts', '.js'],
  },
  module: {
    parser: {
      'css/auto': {
        namedExports: false,
      },
    },
    generator: {
      'css/auto': {
        exportsOnly: false,
      },
    },
    rules: [
      {
        test: /\.ts$/,
        loader: 'builtin:swc-loader',
        options: {
          detectSyntax: 'auto',
        },
      },
      {
        test: /\.s[ac]ss$/i,
        use: [{ loader: 'sass-loader' }],
        type: 'css/auto',
      },
    ],
  },
  output: {
    filename: '[name].cjs',
    iife: false,
    library: {
      type: 'commonjs-static',
    },
  },
  plugins: [new rspack.experiments.RslibPlugin()],
});
