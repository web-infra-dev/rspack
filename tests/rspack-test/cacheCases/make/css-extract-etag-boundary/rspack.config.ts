import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { CssExtractRspackPlugin } from '@rspack/core';

const pluginName = 'CssEtagBoundaryTest';
let firstCssFile: string | undefined;
let step = 0;

export default defineConfig({
  mode: 'development',
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'javascript/auto',
        use: [
          CssExtractRspackPlugin.loader,
          path.join(import.meta.dirname, 'loader.mjs'),
        ],
      },
    ],
  },
  plugins: [
    new CssExtractRspackPlugin({
      filename: '[name].[contenthash:8].css',
    }),
    definePlugin((compiler) => {
      const currentStep = step++;
      let cssReused = false;
      compiler.hooks.compilation.tap(pluginName, (compilation) => {
        compilation.hooks.stillValidModule.tap(pluginName, (module) => {
          if (module.identifier().startsWith('css|')) cssReused = true;
        });
      });
      compiler.hooks.done.tap(pluginName, (stats) => {
        expect(stats.hasErrors()).toBe(false);
        expect(cssReused).toBe(currentStep === 1);
        const cssFile = Object.keys(stats.compilation.assets).find((name) =>
          name.endsWith('.css'),
        );
        expect(cssFile).toBeDefined();
        if (currentStep === 0) {
          firstCssFile = cssFile;
        } else if (currentStep === 1) {
          expect(cssFile).toBe(firstCssFile);
        } else if (currentStep === 2) {
          expect(cssFile).not.toBe(firstCssFile);
        }
      });
    }),
  ],
});
