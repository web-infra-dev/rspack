import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';

const workerPath = path.join(import.meta.dirname, 'worker.js');

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.beforeCompile.tapPromise('Test', async () => {
        const worker = compiler.worker(workerPath, { numWorkers: 2 });

        expect(compiler.worker(workerPath, { numWorkers: 2 })).toBe(worker);
        expect(compiler.worker(workerPath)).not.toBe(worker);

        expect((await worker.run('info')).isMainThread).toBe(false);
        expect(await worker.run('version')).toBe(
          compiler.webpack.rspackVersion,
        );

        const threadIds = await Promise.all(
          Array.from({ length: 6 }, () => worker.run('wait', 50)),
        );
        expect(new Set(threadIds).size).toBe(2);
      });

      compiler.hooks.beforeCompile.tapPromise('TestKey', async () => {
        const worker = compiler.worker(workerPath, {
          numWorkers: 2,
          computeWorkerKey: (_method, _ms, key) => key,
        });
        expect(compiler.worker(workerPath, { numWorkers: 2 })).not.toBe(worker);

        const [a1, b1, a2, b2, a3, b3] = await Promise.all(
          ['a', 'b', 'a', 'b', 'a', 'b'].map((key) =>
            worker.run('wait', 20, key),
          ),
        );
        expect(new Set([a1, a2, a3]).size).toBe(1);
        expect(new Set([b1, b2, b3]).size).toBe(1);
        expect(a1).not.toBe(b1);
      });

      compiler.hooks.beforeCompile.tapPromise('TestTransfer', async () => {
        const worker = compiler.worker(workerPath, { numWorkers: 2 });

        const copied = new ArrayBuffer(8);
        expect(await worker.run('byteLength', copied)).toBe(8);
        expect(copied.byteLength).toBe(8);

        const transferred = new ArrayBuffer(8);
        expect(
          await worker.run(
            { method: 'byteLength', args: [transferred] },
            { transferList: [transferred] },
          ),
        ).toBe(8);
        expect(transferred.byteLength).toBe(0);
      });
    }),
  ],
});
