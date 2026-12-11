import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const payload = path.join(import.meta.dirname, 'payload.js');
const actual = path.join(import.meta.dirname, 'actual.js');
const virtual = path.join(import.meta.dirname, 'virtual.js');
const keepPath = path.join(import.meta.dirname, 'keep-path.js');
const virtualKeepPath = path.join(import.meta.dirname, 'virtual-keep-path.js');
const buttonCss = path.join(import.meta.dirname, 'button.module.css');
const virtualCss = path.join(import.meta.dirname, 'virtual.module.css');

export default defineConfig({
  target: 'web',
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css/auto',
        oneOf: [
          {
            resourceQuery: /^\?inline$/,
            parser: { exportType: 'text' },
          },
        ],
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.compilation.tap(
        'test',
        (_compilation, { normalModuleFactory }) => {
          normalModuleFactory.hooks.resolveForScheme
            .for('fixture')
            .tap('test', (resourceData) => {
              resourceData.path = payload;
              return true;
            });
          normalModuleFactory.hooks.resolveForScheme
            .for('mapped')
            .tap('test', (resourceData) => {
              resourceData.resource = virtual;
              resourceData.path = actual;
              return true;
            });
          normalModuleFactory.hooks.resolveForScheme
            .for('keeppath')
            .tap({ name: 'keeppath-init', stage: -1 }, (resourceData) => {
              resourceData.resource = keepPath;
              resourceData.path = keepPath;
            });
          normalModuleFactory.hooks.resolveForScheme
            .for('keeppath')
            .tap({ name: 'keeppath-override', stage: 0 }, (resourceData) => {
              resourceData.resource = virtualKeepPath;
              resourceData.path = undefined;
              return true;
            });
          normalModuleFactory.hooks.resolveForScheme
            .for('mappedcss')
            .tap('test', (resourceData) => {
              resourceData.resource = `${virtualCss}${resourceData.query ?? ''}`;
              resourceData.path = buttonCss;
              return true;
            });
        },
      );
      compiler.hooks.afterCompile.tap('test', (compilation) => {
        expect(compilation.fileDependencies.has(payload)).toBe(false);
        expect(compilation.fileDependencies.has(actual)).toBe(true);
        expect(compilation.fileDependencies.has(keepPath)).toBe(true);
        expect(compilation.fileDependencies.has(buttonCss)).toBe(true);
      });
    }),
  ],
});
