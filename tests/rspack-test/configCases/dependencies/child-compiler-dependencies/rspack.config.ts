import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import type { Compilation } from '@rspack/core';

const childContext = path.join(import.meta.dirname, 'child');
const childEntry = path.join(childContext, 'index.js');
const missingFile = path.join(childContext, 'missing.js');
const dependencies = [
  ['fileDependencies', childEntry],
  ['contextDependencies', childContext],
  ['missingDependencies', missingFile],
  ['buildDependencies', childEntry],
] as const;

function expectDependencies(compilation: Compilation, present: boolean) {
  for (const [type, dependency] of dependencies) {
    expect(compilation[type].has(dependency)).toBe(present);
  }
}

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      const name = 'ChildDependenciesTest';
      compiler.hooks.make.tapPromise(name, async (compilation) => {
        const childCompiler = compilation.createChildCompiler(name, {
          filename: 'child.js',
        });
        new compiler.rspack.EntryPlugin(childContext, './index.js', {
          name: 'child',
        }).apply(childCompiler);
        const child = await new Promise<Compilation>((resolve, reject) => {
          childCompiler.runAsChild((error, _entries, childCompilation) => {
            if (error) return reject(error);
            resolve(childCompilation!);
          });
        });
        expectDependencies(compilation, false);
        child.contextDependencies.add(childContext);
        child.missingDependencies.add(missingFile);
      });

      compiler.hooks.thisCompilation.tap(name, (compilation) => {
        compilation.hooks.afterProcessAssets.tap(name, () => {
          expectDependencies(compilation, false);
          compilation.children[0].buildDependencies.add(childEntry);
        });
      });

      compiler.hooks.afterCompile.tap(name, (compilation) => {
        if (compilation.compiler === compiler) {
          expectDependencies(compilation, true);
        }
      });
    }),
  ],
});
