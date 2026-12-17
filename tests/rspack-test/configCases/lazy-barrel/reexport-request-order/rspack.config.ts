import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import type { Compilation, Module } from '@rspack/core';

const GATE_SYMBOL = Symbol.for('rspack.test.reexportRequestOrderGate');
const GATE_TIMEOUT = 10000;

const beforeBarrel = path.resolve(import.meta.dirname, 'before/barrel.js');
const afterDir = path.resolve(import.meta.dirname, 'after');
const afterBarrel = path.join(afterDir, 'barrel.js');
const gateLoader = path.resolve(import.meta.dirname, 'gate-loader.cjs');

function createGate(name: string) {
  let open!: () => void;
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  const wait = () =>
    new Promise<void>((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error(`gate "${name}" did not open`)),
        GATE_TIMEOUT,
      );
      opened.then(() => {
        clearTimeout(timer);
        resolve();
      });
    });
  return { open, wait };
}

function isLeafImportConnected(compilation: Compilation, barrel: string) {
  const module = [...compilation.modules].find(
    (module: Module) => module.nameForCondition() === barrel,
  );
  expect(module).toBeDefined();
  const dependency = module!.dependencies.find(
    (dependency) =>
      dependency.type === 'esm import' && dependency.request === './leaf.js',
  );
  expect(dependency).toBeDefined();
  return compilation.moduleGraph.getModule(dependency!) !== null;
}

export default defineConfig({
  mode: 'production',
  devtool: false,
  module: {
    rules: [
      {
        test: path.join(afterDir, 'consumer.js'),
        use: [{ loader: gateLoader, options: { gate: 'barrelProcessed' } }],
      },
    ],
  },
  optimization: {
    sideEffects: true,
    minimize: false,
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap(
        'ReexportRequestOrderTest',
        (compilation, { normalModuleFactory }) => {
          const barrelProcessed = createGate('barrelProcessed');
          (globalThis as Record<symbol, unknown>)[GATE_SYMBOL] = {
            barrelProcessed,
          };

          normalModuleFactory.hooks.beforeResolve.tap(
            'ReexportRequestOrderTest',
            (data) => {
              if (data.request === './leaf.js' && data.context === afterDir) {
                barrelProcessed.open();
              }
            },
          );

          compilation.hooks.finishModules.tap(
            'ReexportRequestOrderTest',
            () => {
              expect(isLeafImportConnected(compilation, beforeBarrel)).toBe(
                isLeafImportConnected(compilation, afterBarrel),
              );
            },
          );
        },
      );

      compiler.hooks.done.tap('ReexportRequestOrderTest', () => {
        delete (globalThis as Record<symbol, unknown>)[GATE_SYMBOL];
      });
    }),
  ],
});
