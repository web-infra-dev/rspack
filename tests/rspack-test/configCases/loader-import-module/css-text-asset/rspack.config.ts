import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig(
  [
    { publicPath: 'auto' as const, expectedPrefix: '' },
    { publicPath: '/public/', expectedPrefix: '/public/' },
  ].map(({ publicPath, expectedPrefix }) => ({
    mode: 'development',
    output: {
      publicPath,
      assetModuleFilename: 'assets/[name][ext]',
    },
    module: {
      rules: [
        {
          test: /index\.js$/,
          loader: './loader.mjs',
          options: {
            expectedPrefix,
          },
        },
        {
          test: /\.css$/,
          type: 'css',
          parser: {
            exportType: 'text',
          },
        },
        {
          test: /\.svg$/,
          type: 'asset/resource',
        },
      ],
    },
    plugins: [
      definePlugin((compiler) =>
        compiler.hooks.done.tap('check-assets', (stats) => {
          expect(stats.hasErrors()).toBe(false);
          expect(stats.compilation.getAsset('assets/icon.svg')).toBeDefined();
          expect(stats.compilation.getAsset('assets/nested.svg')).toBeDefined();
        }),
      ),
    ],
  })),
);
