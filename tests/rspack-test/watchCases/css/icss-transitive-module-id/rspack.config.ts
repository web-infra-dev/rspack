import { defineConfig } from '@rspack/cli';
import type { Compiler, NormalModule } from '@rspack/core';

type ModuleWithId = Omit<NormalModule, 'identifier'> & {
  identifier: string;
  id: string | number | null;
};

class ChangeLeafCssIdPlugin {
  step = 0;

  apply(compiler: Compiler) {
    compiler.hooks.compilation.tap('ChangeLeafCssIdPlugin', (compilation) => {
      const currentStep = this.step++;
      compilation.hooks.beforeModuleIds.tap(
        'ChangeLeafCssIdPlugin',
        (modules) => {
          for (const module of modules as unknown as Iterable<ModuleWithId>) {
            if (module.identifier.includes('c.module.css')) {
              module.id = currentStep === 0 ? 'cid-v1' : 'cid-v2';
            } else if (module.identifier.includes('tokens.js')) {
              module.id = currentStep === 0 ? 'tok-v1' : 'tok-v2';
            }
          }
        },
      );
    });
  }
}

export default defineConfig({
  target: 'node',
  mode: 'development',
  cache: { type: 'memory' },
  incremental: true,
  optimization: {
    moduleIds: 'deterministic',
    concatenateModules: false,
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css/module',
        generator: {
          exportsOnly: false,
          localIdentName: '[id]-[local]',
        },
      },
    ],
  },
  output: {
    cssFilename: 'style.css',
  },
  plugins: [new ChangeLeafCssIdPlugin()],
});
