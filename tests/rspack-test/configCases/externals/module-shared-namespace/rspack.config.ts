import { defineConfig } from '@rspack/cli';

const entries = [
  './default-and-named.js',
  './whole-namespace-and-named.js',
  './import-attributes.js',
  './namespace-and-commonjs.js',
  './separate-scopes.js',
];

export default defineConfig(
  entries.map((entry) => ({
    entry,
    target: 'node',
    output: {
      module: true,
      chunkFormat: 'module',
    },
    externalsType: 'module',
    externals: {
      path: 'path',
      'path/posix': ['path', 'posix'],
      'path/win32': ['path', 'win32'],
    },
  })),
);
