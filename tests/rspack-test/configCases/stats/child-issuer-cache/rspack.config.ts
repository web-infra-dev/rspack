import assert from 'node:assert/strict';
import path from 'node:path';
import type { ModuleSnapshot } from '@rspack/binding';
import { type Compiler, EntryPlugin, type RspackOptions } from '@rspack/core';

export default {
  context: import.meta.dirname,
  optimization: { concatenateModules: false, moduleIds: 'named' },
  plugins: [
    {
      apply(compiler: Compiler) {
        const childCalls = new Map<string, number>();
        compiler.hooks.thisCompilation.tap(
          'ChildIssuerContract',
          (compilation) => {
            compilation.hooks.statsFactory.tap(
              'ChildIssuerContract',
              (factory) => {
                const pathsByModule = new Map<string, object>();
                factory.hooks.extract
                  .for('module')
                  .tap(
                    'ChildIssuerContract',
                    (_object, module: ModuleSnapshot, context) => {
                      const { issuerPath, moduleDescriptor } = module;
                      if (
                        !context.compilation.compiler.isChild() ||
                        !issuerPath?.length
                      ) {
                        return;
                      }
                      const name = moduleDescriptor?.name;
                      assert(name === './first.js' || name === './second.js');
                      const previousPath = pathsByModule.get(name);
                      if (previousPath) {
                        assert.strictEqual(issuerPath, previousPath);
                      } else {
                        pathsByModule.set(name, issuerPath);
                      }
                      assert.deepEqual(
                        issuerPath.map(({ moduleDescriptor }) => ({
                          identifier: path.relative(
                            compiler.context,
                            moduleDescriptor.identifier,
                          ),
                          name: moduleDescriptor.name,
                          id: moduleDescriptor.id,
                        })),
                        [
                          {
                            identifier: 'child-entry.js',
                            name: './child-entry.js',
                            id: './child-entry.js',
                          },
                        ],
                      );
                      childCalls.set(name, (childCalls.get(name) ?? 0) + 1);
                    },
                  );
              },
            );
          },
        );
        compiler.hooks.make.tapAsync(
          'ChildIssuerContract',
          (compilation, callback) => {
            const child = compilation.createChildCompiler(
              'stats-child',
              { filename: 'child.js' },
              [
                new EntryPlugin(compiler.context, './child-entry.js', {
                  name: 'child',
                }),
              ],
            );
            child.runAsChild((error) => callback(error));
          },
        );
        compiler.hooks.done.tap('ChildIssuerContract', (stats) => {
          assert(
            !stats.hasErrors(),
            stats.toString({ all: false, errors: true }),
          );
          stats.toJson({
            all: false,
            modules: true,
            chunks: true,
            chunkModules: true,
            children: true,
            cachedModules: true,
            dependentModules: true,
            ids: true,
          });
          for (const name of ['./first.js', './second.js']) {
            assert(
              (childCalls.get(name) ?? 0) >= 2,
              `expected non-empty child issuer paths in module and chunk stats for ${name}`,
            );
          }
        });
      },
    },
  ],
} satisfies RspackOptions;
