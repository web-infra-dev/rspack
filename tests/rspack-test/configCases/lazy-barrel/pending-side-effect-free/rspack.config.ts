import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const GATE_SYMBOL = Symbol.for('rspack.test.pendingSideEffectFreeGate');

const buildHookBarrel = path.resolve(
  import.meta.dirname,
  'build-hook-barrel.js',
);
const hookUnused = path.resolve(import.meta.dirname, 'hook-unused.js');
const issuerBarrel = path.resolve(import.meta.dirname, 'issuer-barrel.js');
const issuerUnused = path.resolve(import.meta.dirname, 'issuer-unused.js');

export default defineConfig({
  mode: 'production',
  devtool: false,
  module: {
    rules: [
      {
        test: /issuer-barrel\.js$/,
        issuer: /a\.js$/,
        sideEffects: false,
      },
      {
        test: /issuer-barrel\.js$/,
        use: [path.resolve(import.meta.dirname, 'barrel-loader.cjs')],
      },
      {
        test: /[/\\]b\.js$/,
        use: [path.resolve(import.meta.dirname, 'b-loader.cjs')],
      },
    ],
  },
  optimization: {
    sideEffects: true,
    providedExports: true,
    usedExports: true,
    minimize: false,
    concatenateModules: false,
  },
  plugins: [
    definePlugin((compiler) => {
      let buildHookMutated = false;

      compiler.hooks.thisCompilation.tap(
        'PendingSideEffectFreeTest',
        (compilation, { normalModuleFactory }) => {
          buildHookMutated = false;
          let resolveBarrelStarted!: () => void;
          let resolveSecondImporterAdded!: () => void;
          const barrelStarted = new Promise<void>((resolve) => {
            resolveBarrelStarted = resolve;
          });
          const secondImporterAdded = new Promise<void>((resolve) => {
            resolveSecondImporterAdded = resolve;
          });
          (globalThis as Record<symbol, unknown>)[GATE_SYMBOL] = {
            barrelStarted,
            secondImporterAdded,
          };

          let issuerBarrelCreates = 0;
          normalModuleFactory.hooks.createModule.tap(
            'PendingSideEffectFreeTest',
            (data) => {
              if (data.resourceResolveData.resource === issuerBarrel) {
                issuerBarrelCreates += 1;
                if (issuerBarrelCreates === 2) {
                  // Let b -> issuer-barrel reach AddTask while BuildTask(issuer-barrel) is still in flight.
                  setTimeout(resolveSecondImporterAdded, 30);
                }
              }
            },
          );

          compilation.hooks.buildModule.tap(
            'PendingSideEffectFreeTest',
            (module) => {
              const resource = module.nameForCondition();
              if (resource === buildHookBarrel) {
                module.factoryMeta = { sideEffectFree: true };
                buildHookMutated = true;
              } else if (resource === issuerBarrel) {
                resolveBarrelStarted();
              }
            },
          );
        },
      );

      compiler.hooks.done.tap('PendingSideEffectFreeTest', (stats) => {
        delete (globalThis as Record<symbol, unknown>)[GATE_SYMBOL];
        const built = new Set(
          [...stats.compilation.modules].map((module) =>
            module.nameForCondition(),
          ),
        );
        if (buildHookMutated) {
          expect(built.has(hookUnused)).toBe(false);
        }
        expect(built.has(issuerUnused)).toBe(false);
      });
    }),
  ],
});
