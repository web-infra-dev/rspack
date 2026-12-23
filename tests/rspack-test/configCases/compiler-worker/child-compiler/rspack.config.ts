import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';

const workerPath = path.join(import.meta.dirname, 'worker.js');

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.make.tapPromise('Test', async (compilation) => {
        const child = compilation.createChildCompiler('child', {}, []);
        const worker = child.worker(workerPath);

        expect(compiler.worker(workerPath)).toBe(worker);
        expect(await worker.run('add', 1, 2)).toBe(3);
      });
    }),
  ],
});
