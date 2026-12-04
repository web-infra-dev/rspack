import fs from 'node:fs';
import nodeModule from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import type binding from '@rspack/binding';
import { Compilation, Compiler, rspack } from '@rspack/core';
import { describe, expect, it } from 'rstack/test';

const nodeRequire = nodeModule.createRequire(import.meta.url);
const bindingModuleId =
  process.env.RSPACK_BINDING || `${String.fromCharCode(64)}rspack/binding`;

describe('Compiler and Compilation lookup by id', () => {
  it('resolves Compiler and Compilation by id and cleans up previous compilation on rebuild', async () => {
    const nativeBinding: typeof binding = nodeRequire(bindingModuleId);
    const tempDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-compiler-lookup-')),
    );
    const entryFile = path.join(tempDir, 'index.js');
    fs.writeFileSync(entryFile, 'export const value = 1;\n');

    expect(Compiler.__internal__getById(999_999_999)).toBeUndefined();
    expect(Compilation.__internal__getById(999_999_999)).toBeUndefined();
    expect(nativeBinding.JsCompiler.getById(999_999_999)).toBeNull();
    expect(nativeBinding.JsCompilation.getById(999_999_999)).toBeNull();

    const compiler = rspack({
      context: tempDir,
      mode: 'development',
      name: 'lookup-single-compiler',
      entry: entryFile,
      output: {
        path: path.join(tempDir, 'dist'),
      },
    });

    expect(compiler.__internal__id).toBeUndefined();

    const seenCompilations: Compilation[] = [];
    const seenCompilationIds: number[] = [];

    compiler.hooks.compilation.tap('CompilerLookupTest', (compilation) => {
      const compilerId = compiler.__internal__id;
      const compilationId = compilation.__internal__id;

      expect(typeof compilerId).toBe('number');
      expect(typeof compilationId).toBe('number');

      expect(Compiler.__internal__getById(compilerId!)).toBe(compiler);
      expect(Compilation.__internal__getById(compilationId)).toBe(compilation);

      const nativeCompiler = nativeBinding.JsCompiler.getById(compilerId!);
      const nativeCompilation =
        nativeBinding.JsCompilation.getById(compilationId);

      expect(nativeCompiler).not.toBeNull();
      expect(nativeCompilation).not.toBeNull();
      expect(nativeCompiler!.id).toBe(compilerId);
      expect(nativeCompilation!.id).toBe(compilationId);
      expect(nativeBinding.JsCompiler.getById(compilerId!)).toBe(
        nativeCompiler,
      );
      expect(nativeBinding.JsCompilation.getById(compilationId)).toBe(
        nativeCompilation,
      );

      seenCompilations.push(compilation);
      seenCompilationIds.push(compilationId);
    });

    const runOnce = promisify(compiler.run.bind(compiler));

    try {
      const stats1 = await runOnce();
      expect(stats1?.hasErrors()).toBe(false);

      const compilerId = compiler.__internal__id!;
      expect(seenCompilationIds).toHaveLength(1);
      const compilation1 = seenCompilations[0];
      const compilation1Id = seenCompilationIds[0];
      const nativeCompiler1 = nativeBinding.JsCompiler.getById(compilerId);
      const nativeCompilation1 =
        nativeBinding.JsCompilation.getById(compilation1Id);

      expect(Compiler.__internal__getById(compilerId)).toBe(compiler);
      expect(Compilation.__internal__getById(compilation1Id)).toBe(
        compilation1,
      );
      expect(nativeCompiler1).not.toBeNull();
      expect(nativeCompilation1).not.toBeNull();

      // Modify entry and trigger rebuild via second run()
      fs.writeFileSync(entryFile, 'export const value = 2;\n');
      compiler.modifiedFiles = new Set([entryFile]);

      const stats2 = await runOnce();
      expect(stats2?.hasErrors()).toBe(false);

      expect(seenCompilationIds).toHaveLength(2);
      const compilation2 = seenCompilations[1];
      const compilation2Id = seenCompilationIds[1];
      expect(compilation2Id).not.toBe(compilation1Id);

      // Same Compiler remains registered, old compilation id is cleared, new compilation id resolves
      expect(Compiler.__internal__getById(compilerId)).toBe(compiler);
      expect(nativeBinding.JsCompiler.getById(compilerId)).toBe(
        nativeCompiler1,
      );

      expect(Compilation.__internal__getById(compilation1Id)).toBeUndefined();
      expect(nativeBinding.JsCompilation.getById(compilation1Id)).toBeNull();

      const nativeCompilation2 =
        nativeBinding.JsCompilation.getById(compilation2Id);
      expect(Compilation.__internal__getById(compilation2Id)).toBe(
        compilation2,
      );
      expect(nativeCompilation2).not.toBeNull();
      expect(nativeCompilation2).not.toBe(nativeCompilation1);
      expect(nativeCompilation2!.id).toBe(compilation2Id);
    } finally {
      await promisify(compiler.close.bind(compiler))();
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it('isolates multiple independent compilers and child compilers', async () => {
    const tempDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-compiler-multi-')),
    );
    const entryA = path.join(tempDir, 'a.js');
    const entryB = path.join(tempDir, 'b.js');
    fs.writeFileSync(entryA, 'export const a = 1;\n');
    fs.writeFileSync(entryB, 'export const b = 2;\n');

    let childCompiler: Compiler | undefined;
    let childCompilation: Compilation | undefined;
    let parentCompilation: Compilation | undefined;

    const compilerA = rspack({
      context: tempDir,
      mode: 'development',
      name: 'compiler-a',
      entry: entryA,
      output: {
        path: path.join(tempDir, 'dist-a'),
      },
      plugins: [
        {
          apply(compiler) {
            compiler.hooks.compilation.tap(
              'MultiLookupParent',
              (compilation) => {
                parentCompilation = compilation;
              },
            );
            compiler.hooks.make.tapAsync(
              'MultiLookupChild',
              (compilation, callback) => {
                const child = compilation.createChildCompiler(
                  'child-lookup',
                  {},
                  [],
                );
                childCompiler = child;
                child.hooks.compilation.tap('ChildLookup', (comp) => {
                  childCompilation = comp;
                });
                child.runAsChild((err) => {
                  if (err) {
                    callback(err);
                    return;
                  }
                  const parentCompilerId = compiler.__internal__id!;
                  const parentCompilationId = compilation.__internal__id;
                  const childCompilerId = child.__internal__id!;
                  const childCompilationId = childCompilation!.__internal__id;

                  expect(childCompilerId).not.toBe(parentCompilerId);
                  expect(childCompilationId).not.toBe(parentCompilationId);

                  expect(Compiler.__internal__getById(parentCompilerId)).toBe(
                    compiler,
                  );
                  expect(Compiler.__internal__getById(childCompilerId)).toBe(
                    child,
                  );
                  expect(
                    Compilation.__internal__getById(parentCompilationId),
                  ).toBe(compilation);
                  expect(
                    Compilation.__internal__getById(childCompilationId),
                  ).toBe(childCompilation);
                  callback();
                });
              },
            );
          },
        },
      ],
    });

    const compilerB = rspack({
      context: tempDir,
      mode: 'development',
      name: 'compiler-b',
      entry: entryB,
      output: {
        path: path.join(tempDir, 'dist-b'),
      },
    });

    let compilationB: Compilation | undefined;
    compilerB.hooks.compilation.tap('MultiLookupB', (comp) => {
      compilationB = comp;
    });

    const runA = promisify(compilerA.run.bind(compilerA));
    const runB = promisify(compilerB.run.bind(compilerB));

    try {
      const [statsA, statsB] = await Promise.all([runA(), runB()]);
      expect(statsA?.hasErrors()).toBe(false);
      expect(statsB?.hasErrors()).toBe(false);

      const idA = compilerA.__internal__id!;
      const idB = compilerB.__internal__id!;
      const childId = childCompiler!.__internal__id!;

      expect(new Set([idA, idB, childId]).size).toBe(3);

      expect(Compiler.__internal__getById(idA)).toBe(compilerA);
      expect(Compiler.__internal__getById(idB)).toBe(compilerB);
      expect(Compiler.__internal__getById(childId)).toBe(childCompiler);

      expect(
        Compilation.__internal__getById(parentCompilation!.__internal__id),
      ).toBe(parentCompilation);
      expect(
        Compilation.__internal__getById(childCompilation!.__internal__id),
      ).toBe(childCompilation);
      expect(
        Compilation.__internal__getById(compilationB!.__internal__id),
      ).toBe(compilationB);
    } finally {
      await Promise.all([
        promisify(compilerA.close.bind(compilerA))(),
        promisify(compilerB.close.bind(compilerB))(),
      ]);
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });
});
