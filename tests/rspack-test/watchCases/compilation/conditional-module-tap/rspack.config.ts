import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      let step = 0;
      let calls = 0;
      compiler.hooks.compilation.tap('TestPlugin', (compilation) => {
        if (step === 1) {
          compilation.hooks.buildModule.tap('TestPlugin', () => {
            calls++;
          });
        }
      });
      compiler.hooks.done.tap('TestPlugin', () => {
        expect(calls).toBe(step === 1 ? 1 : 0);
        calls = 0;
        step++;
      });
    }),
  ],
});
