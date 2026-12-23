import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';

const workerPath = path.join(import.meta.dirname, 'worker.js');

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      const builds: number[][] = [];

      compiler.hooks.beforeCompile.tapPromise('Test', async () => {
        const worker = compiler.worker(workerPath, { numWorkers: 2 });
        const calls = builds.length === 1 ? 1 : 2;
        const threadIds: number[] = await Promise.all(
          Array.from({ length: calls }, () => worker.run('wait')),
        );
        builds.push(threadIds);

        const [first, second, third] = builds;
        expect(new Set(threadIds).size).toBe(calls);
        if (second) expect(first).toContain(second[0]);
        if (third) {
          expect(third).toContain(second[0]);
          expect(third.filter((id) => first.includes(id))).toEqual(second);
        }
      });
    }),
  ],
});
