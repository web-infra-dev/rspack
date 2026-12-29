const { pathToFileURL } = require('node:url');
const { runNodeCase } = require('@rspack/test-tools/helper/node-case');

const child = pathToFileURL(require.resolve('./build.mjs'));
let first = true;

module.exports = {
  plugins: [
    (compiler) => {
      if (!first) return;
      first = false;
      compiler.hooks.done.tapPromise('CacheLock', async () => {
        const { warnings, reusedCode } = await runNodeCase(child, [
          compiler.options.cache.storage,
        ]);
        expect(warnings).toMatchInlineSnapshot(`
          Array [
            [rspack.cache/loader] Filesystem cache unavailable for this session: Cache database <TEST_ROOT>/js/temp/cache/cacheCases/storage/persistent-cache-lock/.cache/0/loader is already in use,
            [rspack.cache] Filesystem cache unavailable for this session: Cache database <TEST_ROOT>/js/temp/cache/cacheCases/storage/persistent-cache-lock/.cache/0/production is already in use,
          ]
        `);
        expect(reusedCode).toEqual([0, 1]);
      });
    },
  ],
};
