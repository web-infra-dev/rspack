import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { CssExtractRspackPlugin } from '@rspack/core';

const cssFiles: string[] = [];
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
      compiler.hooks.compilation.tap('CssEtagBoundaryTest', (compilation) => {
        compilation.hooks.stillValidModule.tap(
          'CssEtagBoundaryTest',
          (module) => {
            if (module.identifier().startsWith('css|')) cssReused = true;
          },
        );
      });
      compiler.hooks.done.tap('CssEtagBoundaryTest', (stats) => {
        expect(stats.hasErrors()).toBe(false);
        expect(cssReused).toBe(currentStep === 1);
        const cssFile = Object.keys(stats.compilation.assets).find((name) =>
          name.endsWith('.css'),
        );
        expect(cssFile).toBeDefined();
        cssFiles.push(cssFile!);
        if (currentStep === 1) {
          expect(cssFiles[1]).toBe(cssFiles[0]);
        } else if (currentStep === 2) {
          expect(cssFiles[2]).not.toBe(cssFiles[0]);
        }
      });
    }),
  ],
});
