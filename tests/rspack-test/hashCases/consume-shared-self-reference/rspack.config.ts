import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { sharing } from '@rspack/core';

// Each build infers the required version from just one issuer's package.json.
function config(issuer: string) {
  return defineConfig({
    mode: 'production',
    context: path.join(import.meta.dirname, issuer),
    entry: 'my-module/a',
    output: { filename: `${issuer}.js` },
    plugins: [
      new sharing.ConsumeSharedPlugin({
        consumes: { 'my-module/a': { singleton: true, import: false } },
      }),
    ],
  });
}

export default defineConfig([config('my-middleware'), config('my-module')]);
