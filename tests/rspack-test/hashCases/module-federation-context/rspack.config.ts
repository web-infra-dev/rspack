import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { type Configuration, container } from '@rspack/core';

export default defineConfig(
  ['v1', 'enhanced', 'tree-shaking'].flatMap((mode) =>
    ['a', 'longer-workspace-b'].map((directory): Configuration => {
      const enhanced = mode !== 'v1';
      const context = path.resolve(import.meta.dirname, directory);
      const ModuleFederationPlugin = enhanced
        ? container.ModuleFederationPlugin
        : container.ModuleFederationPluginV1;

      return {
        name: mode,
        mode: 'production',
        context,
        entry: './index.js',
        devtool: false,
        output: {
          path: path.resolve(import.meta.dirname, `dist/${mode}/${directory}`),
          filename: '[name].[contenthash].js',
          chunkFilename: '[id].[contenthash].js',
        },
        optimization: {
          moduleIds: 'deterministic',
          chunkIds: 'deterministic',
          minimize: false,
        },
        plugins: [
          new ModuleFederationPlugin({
            name: 'app',
            filename: 'remoteEntry.js',
            exposes: { './lazy': path.resolve(context, 'lazy.js') },
            shared: {
              'shared-lib': {
                import: './shared.js',
                version: '1.0.0',
                requiredVersion: '^1.0.0',
                singleton: true,
              },
              'shared-lib-b': {
                import: path.resolve(context, 'shared-b.js'),
                version: '2.0.0',
                requiredVersion: '^2.0.0',
                singleton: false,
                ...(mode === 'tree-shaking' && {
                  layer: 'client',
                  treeShaking: { mode: 'runtime-infer' as const },
                }),
              },
            },
            ...(enhanced
              ? {
                  manifest: true,
                  runtimePlugins: [path.resolve(context, 'runtime-plugin.js')],
                }
              : {}),
          }),
        ],
      };
    }),
  ),
);
