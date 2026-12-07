import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

class Plugin {
  apply(compiler: Compiler) {
    const { NormalModule } = compiler.rspack;
    let builtLib = false;
    let savedBuildInfo: Record<string, any> | undefined;

    compiler.hooks.compilation.tap('PLUGIN', (compilation) => {
      compilation.hooks.buildModule.tap('PLUGIN', (module) => {
        if (
          module instanceof NormalModule &&
          module.resource?.endsWith('lib.js')
        ) {
          builtLib = true;
          module.buildInfo.fromBuildModule = 'hook';
          savedBuildInfo = module.buildInfo;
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
      expect(buildInfo.buildDependencies.has('./build.txt')).toBe(true);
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
    ],
  },
  plugins: [new Plugin()],
});
