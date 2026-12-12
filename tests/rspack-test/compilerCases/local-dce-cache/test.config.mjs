import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import vm from 'node:vm';
import { DefinePlugin, ProvidePlugin, rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'should preserve local DCE results across persistent cache restores',
  async run() {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'rspack-local-dce-'));
    async function build(newCache, cache, replacement, provide, hidden = '0', typeName = 'first') {
      const compiler = rspack({
        context: import.meta.dirname,
        mode: 'production',
        target: 'node',
        entry: './index.js',
        devtool: false,
        cache: cache && { ...cache, version: provide ? 'with-provide' : 'without-provide' },
        experiments: { newCache },
        optimization: { minimize: false, concatenateModules: false, inlineExports: false },
        output: { path: root, filename: 'bundle.js', library: { type: 'commonjs2' } },
        plugins: [
          new DefinePlugin({ SELECT: replacement, HIDDEN: hidden, 'typeof TYPED': JSON.stringify(typeName) }),
          ...(provide ? [new ProvidePlugin({ UNUSED: './lib' })] : []),
        ],
      });
      let builtEntry = false;
      compiler.hooks.compilation.tap('local-dce-cache', compilation => {
        compilation.hooks.buildModule.tap('local-dce-cache', module => {
          if (module.resource === path.join(import.meta.dirname, 'index.js')) builtEntry = true;
        });
      });
      try {
        const stats = await runCompiler(compiler);
        const { errors, modules } = stats.toJson({
          all: false, errors: true, modules: true, cachedModules: true,
          orphanModules: true, reasons: true, usedExports: true,
        });
        expect(errors).toEqual([]);
        const lib = modules.find(module => module.name === './lib.js');
        const readsImport = lib.reasons.some(reason => reason.type === 'esm import specifier');
        const code = fs.readFileSync(path.join(root, 'bundle.js'), 'utf8');
        const sandbox = { SELECT: 20, module: { exports: {} } };
        vm.runInNewContext(code, sandbox);
        return { builtEntry, output: { code, readsImport, usedExports: lib.usedExports, typeName: sandbox.module.exports.typeName, value: sandbox.module.exports.run() } };
      } finally {
        await closeCompiler(compiler);
      }
    }
    try {
      for (const newCache of [false, true]) {
        const cache = {
          type: 'persistent',
          buildDependencies: [import.meta.filename],
          storage: { type: 'filesystem', location: path.join(root, 'cache-' + newCache) },
        };
        for (const [expression, provide, expectedValue, removed, repeat] of [
          ['0', false, 0, true],
          ['0', false, 0, true, true],
          ['fromDefine', false, 'from lib', false],
          ['alternate', false, 'alternate', true],
          ['alternate', false, 'alternate', true, true],
          ['SELECT', false, 20, true],
          ['SELECT', false, 20, true, true],
          ['fromDefine', false, 'from lib', false],
          ['0', false, 0, true],
          ['0', true, 0, false],
          ['0', true, 0, false, true],
          ['0', false, 0, true],
        ]) {
          const warm = await build(newCache, cache, expression, provide);
          const cold = await build(newCache, false, expression, provide);
          expect(warm.output).toEqual(cold.output);
          expect(cold.builtEntry).toBe(true);
          if (repeat) expect(warm.builtEntry).toBe(false);
          expect(warm.output.usedExports).toEqual(removed ? false : ['default']);
          expect(warm.output.readsImport).toBe(!removed);
          expect(warm.output.value).toBe(expectedValue);
          expect(warm.output.code.includes('function fromDefine')).toBe(!removed);
        }
        // The literal used exclusively in a pruned body had no dependency
        // in the regular walk. A replacement introducing eval must invalidate it.
        for (const hidden of ['0', 'eval("0")', '0']) {
          const warm = await build(newCache, cache, '0', false, hidden);
          const cold = await build(newCache, false, '0', false, hidden);
          expect(warm.output).toEqual(cold.output);
          expect(warm.output.readsImport).toBe(hidden !== '0');
        }
        for (const typeName of ['second', 'first']) {
          const warm = await build(newCache, cache, '0', false, '0', typeName);
          expect(warm.output.typeName).toBe(typeName);
        }
      }
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  },
};
