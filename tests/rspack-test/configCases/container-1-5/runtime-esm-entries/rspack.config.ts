import { createRequire } from 'node:module';
import { defineConfig } from '@rspack/cli';
import { container, type Compiler } from '@rspack/core';

const require = createRequire(import.meta.url);
const bundlerRuntime = '@module-federation/webpack-bundler-runtime';
const implementation = require.resolve('@module-federation/runtime-tools');
const entry = require.resolve(bundlerRuntime + '/bundler', {
  paths: [implementation],
});

export default defineConfig(
  [false, true].map((virtualEntry) => ({
    output: { publicPath: '/' },
    externals: {
      remote: virtualEntry
        ? 'commonjs ./virtualRemote.js'
        : 'commonjs ./inlineRemote.js',
    },
    plugins: [
      new container.ModuleFederationPlugin({
        name: 'alias' + (virtualEntry ? 'Virtual' : 'Inline'),
        filename: virtualEntry ? 'virtualRemote.js' : 'inlineRemote.js',
        implementation,
        library: { type: 'commonjs-module' },
        exposes: { './value': './value.js' },
        shared: virtualEntry
          ? {
              consumer: {
                import: false,
                treeShaking: { mode: 'runtime-infer' },
              },
            }
          : undefined,
      }),
      (compiler: Compiler) => {
        compiler.options.resolve.alias = {
          ...compiler.options.resolve.alias,
          [virtualEntry ? bundlerRuntime : bundlerRuntime + '$']: entry,
        };
      },
    ],
  })),
);
