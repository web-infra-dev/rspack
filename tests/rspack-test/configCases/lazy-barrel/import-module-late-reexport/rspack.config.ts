import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const GATE_SYMBOL = Symbol.for('rspack.test.importModuleLateReexportGate');
const GATE_TIMEOUT = 10000;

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

export default defineConfig({
  mode: 'development',
  devtool: false,
  module: {
    rules: [
      {
        test: path.resolve(import.meta.dirname, 'other.js'),
        use: [{ loader: gateLoader, options: { gate: 'barrelProcessed' } }],
      },
      {
        test: path.resolve(import.meta.dirname, 'bar.js'),
        use: [{ loader: gateLoader, options: { gate: 'fooRequested' } }],
      },
    ],
  },
  optimization: {
    sideEffects: true,
    concatenateModules: false,
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap(
        'ImportModuleLateReexportTest',
        (_compilation, { normalModuleFactory }) => {
          const barrelProcessed = createGate('barrelProcessed');
          const fooRequested = createGate('fooRequested');
          (globalThis as Record<symbol, unknown>)[GATE_SYMBOL] = {
            barrelProcessed,
            fooRequested,
          };

          normalModuleFactory.hooks.beforeResolve.tap(
            'ImportModuleLateReexportTest',
            (data) => {
              if (data.request === './bar.js') {
                barrelProcessed.open();
              } else if (data.request === './foo.js') {
                fooRequested.open();
              }
            },
          );
        },
      );

      compiler.hooks.done.tap('ImportModuleLateReexportTest', () => {
        delete (globalThis as Record<symbol, unknown>)[GATE_SYMBOL];
      });
    }),
  ],
});
