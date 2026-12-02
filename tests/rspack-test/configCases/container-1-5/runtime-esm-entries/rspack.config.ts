import { createRequire } from 'node:module';
import { defineConfig } from '@rspack/cli';
import { container, type Compiler } from '@rspack/core';

const require = createRequire(import.meta.url);
const pluginName = 'CheckFederationEsmEntries';
const implementations = [
  undefined,
  require.resolve('@module-federation/runtime-tools/bundler'),
];
const runtimeTools = require.resolve('@module-federation/runtime-tools');
const runtimeRoot = require.resolve('@module-federation/runtime', {
  paths: [runtimeTools],
});
const publicBundlerRuntime = require.resolve(
  '@module-federation/webpack-bundler-runtime',
  { paths: [runtimeTools] },
);
const runtimePackages = [
  '/@module-federation/runtime-tools/',
  '/@module-federation/runtime/',
  '/@module-federation/runtime-core/',
  '/@module-federation/sdk/',
  '/@module-federation/error-codes/',
  '/@module-federation/webpack-bundler-runtime/',
];

function checkRuntimeModules(compiler: Compiler, implementation?: string) {
  compiler.hooks.compilation.tap(pluginName, (compilation) => {
    compilation.hooks.finishModules.tap(pluginName, (modules) => {
      const resources = [...modules].flatMap((module) =>
        'resource' in module && typeof module.resource === 'string'
          ? [module.resource.replaceAll('\\', '/')]
          : [],
      );
      const runtimeResources = resources.filter((resource) =>
        runtimePackages.some((name) => resource.includes(name)),
      );
      expect(runtimeResources).toContain(
        publicBundlerRuntime.replaceAll('\\', '/'),
      );
      expect(runtimeResources).toContain(
        (implementation ?? runtimeTools).replaceAll('\\', '/'),
      );
      // The ordinary catalog has no full default-export ESM facade yet. Its
      // default family must stay together on CJS, without a second ESM copy.
      // An explicit runtime-tools entry remains the caller's choice.
      expect(runtimeResources).toContain(runtimeRoot.replaceAll('\\', '/'));
      expect(runtimeResources).not.toContainEqual(
        expect.stringMatching(
          /\/(?:webpack-bundler-runtime|runtime|runtime-core|sdk|error-codes)\/.*\.js$/,
        ),
      );
    });
  });
}

export default defineConfig(
  implementations.map((implementation, index) => ({
    resolve: {
      alias: {
        // This package is a dependency of the implementation, rather than a
        // direct dependency of the compiler fixture workspace.
        '@module-federation/webpack-bundler-runtime$': publicBundlerRuntime,
      },
    },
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
            version: '1.0.0',
            requiredVersion: false,
            singleton: true,
          },
        },
      }),
      (compiler: Compiler) => checkRuntimeModules(compiler, implementation),
    ],
  })),
);
