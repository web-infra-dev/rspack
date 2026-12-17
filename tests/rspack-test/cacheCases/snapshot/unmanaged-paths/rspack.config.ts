import { defineConfig } from '@rspack/cli';
import path from 'node:path';

export default defineConfig({
  context: import.meta.dirname,
  snapshot: {
    managedPaths: [path.join(import.meta.dirname, './packages')],
    unmanagedPaths: [
      path.join(import.meta.dirname, 'packages/test_lib/unmanaged'),
    ],
  },
});
