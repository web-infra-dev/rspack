import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  plugins: [
    definePlugin(function () {
      this.hooks.thisCompilation.tap('CheckChunks', (compilation) => {
        const { optimizeChunks, optimizeTree } = compilation.hooks;
        let calls = 0;
        let stops = 0;
        optimizeChunks.tap(
          { name: 'CheckChunks', stage: -1000 },
          (chunks, groups) => {
            expect(chunks.size).toBeGreaterThan(0);
            expect(groups.length).toBeGreaterThan(0);
            calls++;
            if (calls === 1) return true;
          },
        );
        optimizeChunks.tap({ name: 'Stop', stage: 1000 }, () => {
          stops++;
          return false;
        });
        optimizeChunks.tap({ name: 'Skipped', stage: 1001 }, () => {
          throw new Error('A false return should skip later taps');
        });
        optimizeTree.tap('CheckOrder', () => {
          expect(calls).toBeGreaterThanOrEqual(2);
          expect(stops).toBe(1);
        });
      });
    }),
  ],
});
