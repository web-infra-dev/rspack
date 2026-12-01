import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  target: 'web',
  entry: {
    Button: './src/Button.ts',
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
    filename: '[name].js',
    cssFilename: (pathData) => {
      const name = pathData.chunk?.name;
      return name
        ? `${name.replace(/\.module(s?)$/, '_module$1')}.css`
        : '[name].css';
    },
    library: {
      type: 'modern-module',
      preserveModules: path.resolve(import.meta.dirname, 'src'),
    },
  },
  plugins: [new rspack.experiments.RslibPlugin()],
});
