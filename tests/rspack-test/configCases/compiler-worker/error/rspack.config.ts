import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const resolve = (file: string) => path.join(import.meta.dirname, file);

async function getError(promise: Promise<unknown>): Promise<any> {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  throw new Error('Expected the call to reject');
}

export default defineConfig({
  target: 'node',
  node: {
    __dirname: false,
  },
  plugins: [
    definePlugin((compiler) => {
      const { Compilation, sources } = compiler.rspack;

      compiler.hooks.compilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tapPromise(
          { name: 'Test', stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL },
          async () => {
            const worker = compiler.worker(resolve('worker.js'));
            const missing = compiler.worker(resolve('missing.js'));
            const getMessage = async (promise: Promise<unknown>) =>
              (await getError(promise)).message;

            const thrown = await getError(worker.run('fail'));
            const aggregate = await getError(worker.run('failAggregate'));

            const results = {
              thrown: {
                isError: thrown instanceof Error,
                name: thrown.name,
                message: thrown.message,
                code: thrown.code,
                hasWorkerStack: thrown.stack.includes('worker.js'),
                hasUncloneable: 'uncloneable' in thrown,
              },
              aggregate: {
                isAggregateError: aggregate instanceof AggregateError,
                message: aggregate.message,
                messages: aggregate.errors.map((error: Error) => error.message),
              },
              primitive: await getMessage(worker.run('failPrimitive')),
              undefinedValue: await getMessage(worker.run('failUndefined')),
              missingExport: await getMessage(worker.run('nope')),
              constantExport: await getMessage(worker.run('constant')),
              missingModule: await getMessage(missing.run('echo')),
              uncloneableArgument: await getMessage(
                worker.run('echo', () => {}),
              ),
              uncloneableResult: await getMessage(worker.run('createFunction')),
              afterErrors: await worker.run('echo', 'alive'),
            };
            compilation.emitAsset(
              'results.json',
              new sources.RawSource(JSON.stringify(results)),
            );
          },
        );
      });
    }),
  ],
});
