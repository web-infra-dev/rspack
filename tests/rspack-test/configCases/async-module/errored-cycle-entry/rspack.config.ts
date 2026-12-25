import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  entry: {
    main: './index.js',
    entry: './entry.js',
    member: './member.js',
    outside: './outside.js',
    'dynamic-import': './dynamic-import.js',
  },
  output: {
    filename: '[name].js',
  },
  node: {
    __dirname: false,
  },
});
