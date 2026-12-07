import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

class CaptureBuildInfoWarnPlugin {
  apply(compiler: Compiler) {
    const { NormalModule } = compiler.rspack;
    const warnings: string[] = [];
    let builtLib = false;
    compiler.hooks.infrastructureLog.tap(
      'CaptureBuildInfoWarnPlugin',
      (origin, type, args) => {
        if (origin === 'rspack.LoaderRunner' && type === 'warn') {
          warnings.push(args.map(String).join(' '));
          return true;
        }
      },
    );
    compiler.hooks.compilation.tap(
      'CaptureBuildInfoWarnPlugin',
      (compilation) => {
        compilation.hooks.buildModule.tap(
          'CaptureBuildInfoWarnPlugin',
          (module) => {
            if (
              module instanceof NormalModule &&
              module.resource?.endsWith('lib.js')
            ) {
              builtLib = true;
            }
          },
        );
      },
    );
    compiler.hooks.finishMake.tap(
      'CaptureBuildInfoWarnPlugin',
      (compilation) => {
        const module = [...compilation.modules].find(
          (m) => m instanceof NormalModule && m.resource?.endsWith('lib.js'),
        );
        expect(module).toBeDefined();
        expect(module!.buildInfo.cloneable).toBe('ok');
        if (builtLib) {
          expect(
            warnings.some(
              (w) =>
                w.includes('module.buildInfo.onDone') &&
                w.includes('omitted in parallel loader workers'),
            ),
          ).toBe(true);
          expect(typeof module!.buildInfo.onDone).toBe('function');
        }
      },
    );
  }
}

export default defineConfig({
  context: import.meta.dirname,
  module: {
    rules: [
      {
        test: /lib\.js/,
        use: [
          { loader: './worker-loader.mjs', parallel: true, options: {} },
          { loader: './seed-loader.mjs' },
        ],
      },
    ],
  },
  plugins: [new CaptureBuildInfoWarnPlugin()],
});
