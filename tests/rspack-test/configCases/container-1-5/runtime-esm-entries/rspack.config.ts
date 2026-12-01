import { createRequire } from 'node:module';
import { defineConfig } from '@rspack/cli';
import { container, type Compiler } from '@rspack/core';

const require = createRequire(import.meta.url);

function checkRuntimeModules(compiler: Compiler) {
  compiler.hooks.compilation.tap('CheckFederationEsmEntries', (compilation) => {
    compilation.hooks.finishModules.tap('CheckFederationEsmEntries', (modules) => {
      const resources = [...modules].flatMap((module) =>
        'resource' in module && typeof module.resource === 'string'
          ? [module.resource.replaceAll('\\', '/')]
          : [],
      );
      const runtimeResources = resources.filter((resource) =>
        /\/@module-federation\/(?:runtime|runtime-core|sdk|error-codes|webpack-bundler-runtime)\//.test(
          resource,
        ),
      );
      expect(runtimeResources).toContainEqual(
        expect.stringMatching(/\/webpack-bundler-runtime\/dist\/bundler\.js$/),
      );
      expect(runtimeResources).toContainEqual(
        expect.stringMatching(/\/runtime\/dist\/bundler\.js$/),
      );
      expect(
        runtimeResources.filter((resource) => resource.endsWith('.cjs')),
      ).toEqual([]);
    });
  });
}

export default defineConfig(
  [undefined, require.resolve('@module-federation/runtime-tools/bundler')].map(
    (implementation, index) => ({
      optimization: {
        minimize: false,
        concatenateModules: false,
        usedExports: false,
        sideEffects: false,
      },
      externals: { './remoteEntry.js': 'commonjs ./remoteEntry.js' },
      plugins: [
        new container.ModuleFederationPlugin({
          name: `esm-runtime-${index}`,
          filename: 'remoteEntry.js',
          implementation,
          library: { type: 'commonjs-module' },
          exposes: { './value': './exposed.js' },
          shared: {
            'shared-value': {
              import: './value.js',
              requiredVersion: false,
              singleton: true,
            },
          },
        }),
        checkRuntimeModules,
      ],
    }),
  ),
);
