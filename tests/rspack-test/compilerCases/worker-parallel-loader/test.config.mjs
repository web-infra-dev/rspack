import { runNodeCase } from '@rspack/test-tools/helper/node-case';

const descriptions = {
  'fallback-close':
    'falls back to per-worker parallel loader pools and exits cleanly on close',
  'fallback-terminate':
    'falls back to per-worker parallel loader pools and survives terminate',
  'shared-close':
    'shares the main-thread parallel loader pool across worker and main compilers',
  'shared-terminate':
    'recovers shared loader workers without deadlocking when a compiler worker is terminated',
  'late-main-warning':
    'warns when @rspack/core is loaded on main after a worker already started a fallback pool',
};

export default Object.entries(descriptions).map(([mode, description]) => ({
  name: mode,
  description,
  skip: Boolean(process.env.WASM),
  async run() {
    await runNodeCase(new URL('./workers.mjs', import.meta.url), [mode]);
  },
}));
