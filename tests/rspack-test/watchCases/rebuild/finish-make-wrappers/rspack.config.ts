import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import {
  type Compilation,
  DefinePlugin,
  EntryPlugin,
  type LoaderContext,
  type Module,
  NormalModule,
  type RspackOptions,
} from '@rspack/core';

function findModule(compilation: Compilation, name: string) {
  const file = path.join(compilation.compiler.context, name);
  return [...compilation.modules].find(
    (m) => m instanceof NormalModule && m.resource === file,
  );
}

function rebuild(compilation: Compilation, module: Module) {
  return new Promise<Module>((resolve, reject) => {
    compilation.rebuildModule(module, (error, result) => {
      if (error !== null) reject(error);
      else resolve(result!);
    });
  });
}

function addEntry(compilation: Compilation, name: string) {
  return new Promise<void>((resolve, reject) => {
    compilation.addEntry(
      compilation.compiler.context,
      EntryPlugin.createDependency('./' + name + '.js'),
      { name, filename: name + '.js' },
      (error) => (error ? reject(error) : resolve()),
    );
  });
}

function checkWrappers(operation: string) {
  return definePlugin((compiler) => {
    let initial = true;
    let drop = false;
    compiler.hooks.thisCompilation.tap('Wrappers', (compilation) => {
      // Trigger a rebuild without making any source module dirty.
      compilation.fileDependencies.add(
        path.join(compiler.context, 'trigger.txt'),
      );
      if (operation === 'orphan') {
        NormalModule.getCompilationHooks(compilation).loader.tap(
          'Wrappers',
          (loader: LoaderContext & { drop?: boolean }) => {
            loader.drop = drop;
          },
        );
      }
    });
    compiler.hooks.finishMake.tapPromise('Wrappers', async (compilation) => {
      if (initial) {
        initial = false;
        return;
      }
      if (operation === 'orphan') {
        const orphan = findModule(compilation, 'h.js');
        expect(orphan).toBeDefined();
        drop = true;
        await rebuild(compilation, findModule(compilation, 'a.js')!);
        expect(findModule(compilation, 'h.js')).toBeUndefined();
        await addEntry(compilation, 'h');
        const readded = findModule(compilation, 'h.js');
        expect(readded).toBeDefined();
        expect(readded).not.toBe(orphan);
        return;
      }

      const { builtModules } = compilation;
      expect(builtModules.size).toBe(0);
      const original = findModule(compilation, 'a.js')!;
      const rebuilt = await rebuild(compilation, original);
      expect(rebuilt).not.toBe(original);
      expect(builtModules.has(original)).toBe(false);
      expect(builtModules.has(rebuilt)).toBe(true);
      expect(builtModules.size).toBe(1);
      expect(builtModules.values().next().value).toBe(rebuilt);

      if (operation === 'addEntry') {
        await addEntry(compilation, 'extra');
      } else {
        await rebuild(compilation, findModule(compilation, 'k.js')!);
      }

      expect(rebuilt.buildInfo).toBeDefined();
      expect(findModule(compilation, 'a.js')).toBe(rebuilt);
      expect(compilation.builtModules).toBe(builtModules);
      expect(builtModules.size).toBe(2);
    });
  });
}

export default defineConfig(
  ['rebuildModule', 'addEntry', 'orphan'].map(
    (operation, index): RspackOptions => ({
      name: operation,
      cache: operation !== 'orphan',
      incremental: true,
      output: { filename: 'bundle' + index + '.js' },
      module: {
        rules:
          operation === 'orphan'
            ? [{ test: /[\\/]a\.js$/, loader: './drop-loader.cjs' }]
            : [],
      },
      plugins: [
        new DefinePlugin({ OPERATION: JSON.stringify(operation) }),
        checkWrappers(operation),
      ],
    }),
  ),
);
