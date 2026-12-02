import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { type ProvidesObject, sharing } from '@rspack/core';

let compilerIndex = 0;

export default defineConfig({
  cache: {
    type: 'persistent',
  },
  optimization: {
    minimize: false,
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const index = compilerIndex++;
        compiler.options.resolve.alias = {
          ...compiler.options.resolve.alias,
          'alias-state': path.join(compiler.context, 'aliased.js'),
          'before-original': path.join(compiler.context, 'before.js'),
          'before-effective': path.join(compiler.context, 'before.js'),
          'after-original': path.join(compiler.context, 'after.js'),
          unversioned: path.join(compiler.context, 'unversioned/index.js'),
        };
        compiler.hooks.normalModuleFactory.tap(
          'RewriteSharedRequest',
          (factory) => {
            factory.hooks.beforeResolve.tap('RewriteSharedRequest', (data) => {
              if (data.request === 'before-original') {
                data.request = 'before-effective';
              }
            });
            factory.hooks.afterResolve.tap('RewriteSharedRequest', (data) => {
              if (data.request === 'after-original') {
                data.request = 'after-effective';
              }
            });
          },
        );
        new sharing.ConsumeSharedPlugin({
          consumes: {
            state: { singleton: true, eager: true, requiredVersion: false },
            'prefix/': { singleton: true, eager: true, requiredVersion: false },
          },
        }).apply(compiler);
        const provides: ProvidesObject<false> = {
          'prefix/': { shareKey: 'prefix/', eager: true },
          'alias-state': { shareKey: 'alias-public', eager: true },
          'before-original': { shareKey: 'incorrect-before', eager: true },
          'before-effective': { shareKey: 'before', eager: true },
          'after-original': { shareKey: 'incorrect-after', eager: true },
          'after-effective': { shareKey: 'after', eager: true },
          unversioned: { shareKey: 'unversioned', eager: true },
          [path.join(compiler.context, 'absolute.js')]: {
            shareKey: 'absolute',
            version: '4.5.6',
            eager: true,
          },
        };
        if (index >= 2) {
          provides.unversioned = {
            shareKey: 'unversioned',
            eager: true,
            version: '9.8.7',
          };
        }
        if (index !== 2) {
          provides.state = {
            shareKey: index === 3 ? 'renamed-state' : 'state',
            eager: true,
          };
        }
        new sharing.ProvideSharedPlugin({ provides }).apply(compiler);
      },
    }),
  ],
});
