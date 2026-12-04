import { runNodeCase } from '@rspack/test-tools/helper/node-case';

export default ['close', 'terminate'].map((mode) => ({
  name: mode,
  description: `isolates parallel loader pools per compiler worker after ${mode}`,
  skip: Boolean(process.env.WASM),
  async run() {
    await runNodeCase(new URL('./workers.mjs', import.meta.url), [mode]);
  },
}));
