import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const starTarget = path.resolve(import.meta.dirname, 'star-target.js');

export default defineConfig({
  mode: 'development',
  devtool: false,
  module: {
    parser: {
      javascript: {
        exportsPresence: false,
      },
    },
  },
  optimization: {
    sideEffects: true,
    usedExports: true,
    concatenateModules: false,
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.done.tap('Test', (stats) => {
        const built = [...stats.compilation.modules].map((module) =>
          module.nameForCondition(),
        );
        expect(built).not.toContain(starTarget);
      });
    }),
  ],
});
