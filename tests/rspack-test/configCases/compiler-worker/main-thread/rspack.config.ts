import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const workerPath = path.join(import.meta.dirname, 'worker.js');

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.beforeCompile.tapPromise('Test', async () => {
        const worker = compiler.worker(workerPath);

        expect(compiler.worker(workerPath)).toBe(worker);
        expect(compiler.worker(pathToFileURL(workerPath))).toBe(worker);
        expect(compiler.worker(workerPath, { numWorkers: 0 })).toBe(worker);

        expect(await worker.run('add', 1, 2)).toBe(3);
        expect(await worker.run({ method: 'add', args: [1, 2] })).toBe(3);
        expect(await worker.run('isMainThread')).toBe(true);
        expect(await worker.run('ownsWebpack', compiler.webpack)).toBe(true);

        const uncloneable = () => {};
        expect(await worker.run('echo', uncloneable)).toBe(uncloneable);
      });
    }),
  ],
});
