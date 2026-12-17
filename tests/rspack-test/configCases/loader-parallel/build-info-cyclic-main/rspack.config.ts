import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

class Plugin {
  apply(compiler: Compiler) {
    const { NormalModule } = compiler.rspack;
    let mainOnlyCyclic: Record<string, unknown> | undefined;
    let mainLoaderCyclic: Record<string, unknown> | undefined;

    compiler.hooks.compilation.tap('PLUGIN', (compilation) => {
      compilation.hooks.buildModule.tap('PLUGIN', (module) => {
        if (!(module instanceof NormalModule)) {
          return;
        }
        if (module.resource?.endsWith('main-only.js')) {
          const cyclic: Record<string, unknown> = { label: 'main-only' };
          cyclic.self = cyclic;
          module.buildInfo.cyclic = cyclic;
          mainOnlyCyclic = cyclic;
        } else if (module.resource?.endsWith('main-loader-only.js')) {
          const cyclic: Record<string, unknown> = {
            label: 'main-loader-only',
          };
          cyclic.self = cyclic;
          module.buildInfo.cyclic = cyclic;
          mainLoaderCyclic = cyclic;
        } else if (module.resource?.endsWith('parallel.js')) {
          module.buildInfo.fromBuildModule = 'hook';
        }
      });
    });

    compiler.hooks.finishMake.tap('PLUGIN', (compilation) => {
      const moduleOf = (suffix: string) =>
        [...compilation.modules].find(
          (m) => m instanceof NormalModule && m.resource?.endsWith(suffix),
        )!;

      const mainOnlyBuildInfo = moduleOf('main-only.js').buildInfo;
      expect(mainOnlyBuildInfo.cyclic).toBe(mainOnlyCyclic);
      expect(mainOnlyBuildInfo.cyclic.self).toBe(mainOnlyBuildInfo.cyclic);

      const mainLoaderBuildInfo = moduleOf('main-loader-only.js').buildInfo;
      expect(mainLoaderBuildInfo.cyclic).toBe(mainLoaderCyclic);
      expect(mainLoaderBuildInfo.cyclic.self).toBe(mainLoaderBuildInfo.cyclic);
      expect(mainLoaderBuildInfo.touchedByMainLoader).toBe(true);

      const parallelBuildInfo = moduleOf('parallel.js').buildInfo;
      expect(parallelBuildInfo.fromBuildModule).toBe('hook');
      expect(parallelBuildInfo.parallel).toBe(true);
    });
  }
}

export default defineConfig({
  context: import.meta.dirname,
  cache: false,
  module: {
    rules: [
      {
        test: /main-loader-only\.js/,
        use: [{ loader: './main-loader.mjs' }],
      },
      {
        test: /parallel\.js/,
        use: [
          {
            loader: './worker-loader.mjs',
            parallel: true,
            options: {},
          },
        ],
      },
    ],
  },
  plugins: [new Plugin()],
});
