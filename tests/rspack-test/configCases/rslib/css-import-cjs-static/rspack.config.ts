import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  target: 'web',
  entry: {
    Button: './src/Button.ts',
    reset: './src/reset.scss',
    'button.module': './src/button.module.scss',
  },
  resolve: {
    extensions: ['.ts', '.js'],
  },
  externalsType: 'commonjs-import',
  externals: {
    './reset.scss': './reset.css',
    './button.module.scss': './button.module.cjs',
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
    cssFilename: (pathData) => {
      const name = pathData.chunk?.name;
      return name
        ? `${name.replace(/\.module(s?)$/, '_module$1')}.css`
        : '[name].css';
    },
    iife: false,
    chunkFormat: 'commonjs',
    library: {
      type: 'commonjs-static',
    },
  },
  plugins: [new rspack.experiments.RslibPlugin()],
});
