import { defineConfig } from '@rspack/cli';
import { CssExtractRspackPlugin as Extract, experiments } from '@rspack/core';

const split = (name: string, test: RegExp) => ({ name, test, enforce: true });

export default defineConfig(
  [false, true].map((extract) => ({
    target: 'web',
    module: {
      rules: [
        { test: /\.txt$/, type: 'asset/resource' },
        extract
          ? {
              test: /\.css$/,
              type: 'javascript/auto',
              use: [Extract.loader, 'css-loader'],
            }
          : { test: /\.css$/, type: 'css' },
      ],
    },
    optimization: {
      chunkIds: 'named',
      concatenateModules: !extract,
      splitChunks: {
        cacheGroups: {
          shared: split('shared', /shared\.js$|icon\.txt$/),
          heavy: split('heavy', /heavy\.js$/),
          style: split('style', /style\.css$/),
          mixed: split('mixed', /plugin\.js$|mixed\.css$/),
          weak: split('weak-dep', /weak-dep\.js$/),
          direct: split('direct', /direct\.js$/),
        },
      },
    },
    plugins: [
      new experiments.VirtualModulesPlugin({
        'matcher.js': 'export { value } from "./shared";',
        'shared.js': 'export const value = require("./icon.txt");',
        'icon.txt': 'icon',
        'plugin.js':
          'import "./style.css"; import "./mixed.css"; require("./direct"); export const value = require("./heavy");',
        'style.css': '.global { color: green; }',
        'mixed.css': '.plugin { color: blue; }',
        'heavy.js': 'module.exports = "heavy";',
        'direct.js': 'module.exports = "direct";',
        'weak.js': 'export const value = require("./weak-bridge");',
        'weak-bridge.js': 'module.exports = require("./weak-dep");',
        'weak-dep.js': 'module.exports = "weak-dep";',
        'nested.js': 'export { load } from "./load-child";',
        'load-child.js': 'export const load = () => import("./child");',
        'child.js': 'export const value = require("./heavy");',
      }),
      ...(extract ? [new Extract()] : []),
    ],
  })),
);
