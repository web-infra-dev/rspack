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
  externalsType: 'module',
  externals: {
    './reset.scss': './reset.css',
    './button.module.scss': './button.module.mjs',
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
    filename: '[name].mjs',
    cssFilename: (pathData) => {
      const name = pathData.chunk?.name;
      return name
        ? `${name.replace(/\.module(s?)$/, '_module$1')}.css`
        : '[name].css';
    },
    module: true,
    library: {
      type: 'module',
    },
  },
  plugins: [new rspack.experiments.RslibPlugin()],
});
