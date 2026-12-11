import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { type Configuration, container } from '@rspack/core';

export default defineConfig(
  [false, true].flatMap((enhanced) =>
    ['a', 'longer-workspace-b'].map((directory): Configuration => {
      const context = path.resolve(import.meta.dirname, directory);
      const ModuleFederationPlugin = enhanced
        ? container.ModuleFederationPlugin
        : container.ModuleFederationPluginV1;

      return {
        mode: 'production',
        context,
        entry: './index.js',
        devtool: false,
        output: {
          path: path.resolve(
            import.meta.dirname,
            `dist/${enhanced ? 'enhanced' : 'v1'}/${directory}`,
          ),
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
