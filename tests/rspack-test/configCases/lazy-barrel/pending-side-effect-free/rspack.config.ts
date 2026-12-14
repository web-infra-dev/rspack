import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const GATE_SYMBOL = Symbol.for('rspack.test.pendingSideEffectFreeGate');
const GATE_TIMEOUT = 10000;

const buildHookBarrel = path.resolve(
  import.meta.dirname,
  'build-hook-barrel.js',
);
const hookUnused = path.resolve(import.meta.dirname, 'hook-unused.js');
const issuerBarrel = path.resolve(import.meta.dirname, 'issuer-barrel.js');
const issuerUnused = path.resolve(import.meta.dirname, 'issuer-unused.js');
const bTail = path.resolve(import.meta.dirname, 'b-tail.js');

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
          const barrelStarted = createGate('barrelStarted');
          const secondImporterCreated = createGate('secondImporterCreated');
          const secondImporterAdded = createGate('secondImporterAdded');
          (globalThis as Record<symbol, unknown>)[GATE_SYMBOL] = {
            barrelStarted,
            secondImporterAdded,
          };

          normalModuleFactory.hooks.beforeResolve.tapPromise(
            'PendingSideEffectFreeTest',
            async (data) => {
              if (data.request === './b-tail.js') {
                await secondImporterCreated.wait();
              }
            },
          );

          let issuerBarrelCreates = 0;
          normalModuleFactory.hooks.createModule.tap(
            'PendingSideEffectFreeTest',
            (data) => {
              if (data.resourceResolveData.resource === issuerBarrel) {
                issuerBarrelCreates += 1;
                if (issuerBarrelCreates === 2) {
                  secondImporterCreated.open();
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
                barrelStarted.open();
              } else if (resource === bTail) {
                secondImporterAdded.open();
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
        expect(buildHookMutated).toBe(true);
        expect(built.has(hookUnused)).toBe(false);
        expect(built.has(issuerUnused)).toBe(false);
      });
    }),
  ],
});
