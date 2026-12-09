import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

class Plugin {
  apply(compiler: Compiler) {
    const { NormalModule } = compiler.rspack;
    let builtLib = false;
    let savedBuildInfo: Record<string, any> | undefined;
    let builtInterleaved = false;
    let savedInterleavedBuildInfo: Record<string, any> | undefined;
    let sawWorkerTrailInMain = false;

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
          }
        }
      });

      NormalModule.getCompilationHooks(compilation).loader.tap(
        'PLUGIN',
        (_loaderContext, module) => {
          if (
            module instanceof NormalModule &&
            module.resource?.endsWith('interleaved.js') &&
            savedInterleavedBuildInfo?.trail
          ) {
            expect(savedInterleavedBuildInfo.trail).toEqual(['worker-1']);
            sawWorkerTrailInMain = true;
            // Mutate through the saved reference without accessing `module.buildInfo`.
            savedInterleavedBuildInfo.viaSavedRef = 'main';
          }
        },
      );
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
          { loader: './main-noop-loader.mjs' },
          {
            loader: './worker-first-loader.mjs',
            parallel: true,
            options: {},
          },
        ],
      },
    ],
  },
  plugins: [new Plugin()],
});
