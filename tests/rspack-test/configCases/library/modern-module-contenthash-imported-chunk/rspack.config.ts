import path from 'node:path';
import { defineConfig } from '@rspack/cli';

const group = (name: string, file = name) => ({
  test: new RegExp(`[\\\\/]${file}\\.js$`),
  name,
  enforce: true,
});

const createConfig = (value: string) => ({
  mode: 'production' as const,
  target: 'node' as const,
  entry: { main: './main.js' },
  resolve: {
    alias: { value: path.resolve(import.meta.dirname, 'values', value) },
  },
  output: {
    filename: `${value}/[name]-[contenthash].js`,
    module: true,
    library: { type: 'modern-module' as const },
  },
  optimization: {
    minimize: false,
    realContentHash: true,
    splitChunks: {
      cacheGroups: {
        importer: group('importer'),
        circular: group('circular'),
        value: group('value', '(one|two)'),
        unrelated: group('unrelated'),
      },
    },
  },
});

export default defineConfig([
  createConfig('one'),
  createConfig('two'),
  {
    target: 'node',
    entry: { index: './index.js' },
    output: { filename: 'index.mjs', module: true },
  },
]);
