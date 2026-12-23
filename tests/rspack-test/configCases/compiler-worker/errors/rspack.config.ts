import { defineConfig, definePlugin } from '@rspack/cli';
import path from 'node:path';

const workerPath = path.join(import.meta.dirname, 'worker.js');

async function getError(promise: Promise<unknown>): Promise<any> {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  throw new Error('Expected the call to reject');
}

export default defineConfig({
  plugins: [
    definePlugin((compiler) => {
      const logs: string[] = [];
      compiler.hooks.infrastructureLog.tap('Test', (name, type, args) => {
        if (name !== 'WorkerFarm') return;
        logs.push(`${type}: ${args.join(' ')}`);
        return true;
      });

      compiler.hooks.beforeCompile.tapPromise('Test', async () => {
        expect(() => compiler.worker('./worker.js')).toThrow(
          "'workerPath' must be absolute, got './worker.js'",
        );
        expect(() => compiler.worker(workerPath, { numWorkers: -1 })).toThrow(
          "'numWorkers' must be a non-negative number, got -1",
        );

        for (const numWorkers of [0, 1]) {
          const worker = compiler.worker(workerPath, { numWorkers });

          const error = await getError(worker.run('fail'));
          expect(error).toBeInstanceOf(RangeError);
          expect(error.message).toBe('out of range');
          expect(error.type).toBe('RangeError');
          expect(error.code).toBe('E_RANGE');
          expect(error.stack).toContain('worker.js');
          expect('uncloneable' in error).toBe(false);

          for (const method of ['missing', 'constant']) {
            expect((await getError(worker.run(method))).message).toBe(
              `${workerPath} has no export named ${method}`,
            );
          }

          const buffer = new ArrayBuffer(1);
          const task = { method: 'echo', args: [buffer] as [ArrayBuffer] };
          expect(
            (
              await getError(
                worker.run(task, { transferList: [buffer, buffer] }),
              )
            ).message,
          ).toBe("'transferList' must not contain duplicate buffers");
        }

        const threaded = compiler.worker(workerPath, { numWorkers: 1 });
        const cloneError = await getError(threaded.run('echo', () => {}));
        expect(cloneError.name).toBe('WorkerJobCloneError');
        expect(cloneError.code).toBe('ERR_WEBPACK_WORKER_JOB_CLONE');
        expect(await threaded.run('echo', 'still alive')).toBe('still alive');
      });

      compiler.hooks.beforeCompile.tapPromise('TestCrash', async () => {
        const worker = compiler.worker(workerPath, { numWorkers: 1 });

        expect(await worker.run('exit')).toBe('main thread');
        expect(logs).toEqual([
          expect.stringMatching(
            /^error: Worker \d+ exited with code 3 during exit; the call ran on the main thread instead$/,
          ),
        ]);

        const buffer = new ArrayBuffer(1);
        expect(
          (
            await getError(
              worker.run(
                { method: 'exit', args: [buffer] },
                { transferList: [buffer] },
              ),
            )
          ).message,
        ).toMatch(/^Worker \d+ exited with code 3 during exit$/);
        expect(logs).toHaveLength(1);
      });
    }),
  ],
});
