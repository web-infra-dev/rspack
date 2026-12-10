import { runCompiler } from '@rspack/test-tools/helper/lifecycle';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'parallel loaders should see environment changes between builds',
  options() {
    return {
      cache: false,
      module: {
        rules: [
          { use: [{ loader: './env-loader.mjs', parallel: true, options: {} }] },
        ],
      },
    };
  },
  async build(_context, compiler) {
    const key = 'RSPACK_TEST_PARALLEL_LOADER_ENV';
    const previous = process.env[key];
    try {
      for (const value of ['first', 'second']) {
        process.env[key] = value;
        const stats = await runCompiler(compiler);
        expect(stats.hasErrors()).toBe(false);
        const assets = stats.compilation.getAssets().map(asset => asset.name);
        expect(assets).toContain(`${value}.txt`);
      }
    } finally {
      if (previous === undefined) delete process.env[key];
      else process.env[key] = previous;
    }
  },
};
