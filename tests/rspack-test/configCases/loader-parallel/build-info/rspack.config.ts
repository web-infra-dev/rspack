import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

let onMainCallback: (() => void) | undefined;

class Plugin {
  apply(compiler: Compiler) {
    const { NormalModule } = compiler.rspack;
    let builtLib = false;
    let savedBuildInfo: Record<string, any> | undefined;
    let builtInterleaved = false;
    let savedInterleavedBuildInfo: Record<string, any> | undefined;
    let builtWorkerOnly = false;
    let savedWorkerOnlyBuildInfo: Record<string, any> | undefined;
    let sawWorkerTrailInMain = false;

    onMainCallback = () => {
      expect(savedInterleavedBuildInfo?.trail).toEqual(['worker-1']);
      sawWorkerTrailInMain = true;
      // Mutate through the saved reference without accessing `module.buildInfo`.
      savedInterleavedBuildInfo!.viaSavedRef = 'main';
    };

    compiler.hooks.compilation.tap('PLUGIN', (compilation) => {
      compilation.hooks.buildModule.tap('PLUGIN', (module) => {
        if (module instanceof NormalModule) {
          if (module.resource?.endsWith('lib.js')) {
            builtLib = true;
            module.buildInfo.fromBuildModule = 'hook';
            savedBuildInfo = module.buildInfo;
          } else if (module.resource?.endsWith('interleaved.js')) {
            builtInterleaved = true;
            module.buildInfo.fromBuildModule = 'hook';
            savedInterleavedBuildInfo = module.buildInfo;
          } else if (module.resource?.endsWith('worker-only.js')) {
            builtWorkerOnly = true;
            module.buildInfo.fromBuildModule = 'hook';
            savedWorkerOnlyBuildInfo = module.buildInfo;
          }
        }
      });
    });

    compiler.hooks.finishMake.tap('PLUGIN', (compilation) => {
      const module = [...compilation.modules].find(
        (m) => m instanceof NormalModule && m.resource?.endsWith('lib.js'),
      )!;
      const { buildInfo } = module;

      if (builtLib) {
        expect(buildInfo).toBe(savedBuildInfo);
      }
      expect(buildInfo.fromBuildModule).toBe('hook');
      expect(buildInfo.parallel).toBe(true);
      expect(buildInfo.trail).toEqual(['main', 'worker']);
      expect(buildInfo.nested).toEqual({ items: ['main', 'worker'] });
      expect(buildInfo.workerSet).toEqual(new Set(['w1', 'w2']));
      expect(buildInfo.workerLarge).toEqual({ payload: 'w'.repeat(1024) });
      expect(buildInfo.buildDependencies.has('./build.txt')).toBe(true);

      const interleaved = [...compilation.modules].find(
        (m) =>
          m instanceof NormalModule && m.resource?.endsWith('interleaved.js'),
      )!;
      const interleavedBuildInfo = interleaved.buildInfo;
      if (builtInterleaved) {
        expect(sawWorkerTrailInMain).toBe(true);
        expect(interleavedBuildInfo).toBe(savedInterleavedBuildInfo);
      }
      expect(interleavedBuildInfo.fromBuildModule).toBe('hook');
      expect(interleavedBuildInfo.viaSavedRef).toBe('main');
      expect(interleavedBuildInfo.trail).toEqual(['worker-1', 'worker-2']);

      const workerOnly = [...compilation.modules].find(
        (m) =>
          m instanceof NormalModule && m.resource?.endsWith('worker-only.js'),
      )!;
      const workerOnlyBuildInfo = workerOnly.buildInfo;
      if (builtWorkerOnly) {
        expect(workerOnlyBuildInfo).toBe(savedWorkerOnlyBuildInfo);
      }
      expect(Object.hasOwn(workerOnlyBuildInfo, 'fromBuildModule')).toBe(false);
      expect(workerOnlyBuildInfo.fromWorkerOnly).toBe('done');
    });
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
      {
        test: /interleaved\.js/,
        use: [
          {
            loader: './worker-second-loader.mjs',
            parallel: true,
            options: {},
          },
          {
            loader: './main-noop-loader.mjs',
            options: {
              onMain() {
                onMainCallback?.();
              },
            },
          },
          {
            loader: './worker-first-loader.mjs',
            parallel: true,
            options: {},
          },
        ],
      },
      {
        test: /worker-only\.js/,
        use: [
          {
            loader: './worker-only-loader.mjs',
            parallel: true,
            options: {},
          },
        ],
      },
    ],
  },
  plugins: [new Plugin()],
});
