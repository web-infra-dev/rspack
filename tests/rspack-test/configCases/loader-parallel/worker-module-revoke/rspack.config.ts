import { randomUUID } from 'node:crypto';
import { BroadcastChannel } from 'node:worker_threads';
import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

export default defineConfig(() => {
  const channelName = `rspack-worker-module-revoke-${randomUUID()}`;
  const channel = new BroadcastChannel(channelName);
  const result = new Promise<Record<string, string>>((resolve) => {
    channel.onmessage = (event) => {
      channel.close();
      resolve(event.data as Record<string, string>);
    };
  });

  return {
    context: import.meta.dirname,
    module: {
      rules: [
        {
          test: /lib\.js$/,
          use: [
            {
              loader: './loader.mjs',
              parallel: true,
              options: { channelName },
            },
          ],
        },
      ],
    },
    plugins: [
      (compiler: Compiler) => {
        compiler.hooks.compilation.tap('WorkerModuleRevoke', (compilation) => {
          compilation.hooks.finishModules.tapPromise(
            'WorkerModuleRevoke',
            async () => {
              const errors = await result;
              for (const message of Object.values(errors)) {
                expect(message).toContain(
                  'Worker Module is unavailable after its loader task has completed',
                );
              }
              expect(Object.keys(errors).sort()).toEqual([
                'assets',
                'buildInfo',
                'identifier',
                'matchResource',
                'type',
              ]);
            },
          );
        });
      },
    ],
  };
});
