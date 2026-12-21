import path from 'node:path';

const cacheError =
  'Expected a boolean or object at `ruleSet[1].rules[0].use[0].cache`.';

/** @type {import('@rspack/test-tools').TErrorCaseConfig[]} */
export default [
  ['invalid', cacheError],
  [null, cacheError],
  [[], cacheError],
  [
    { version: 123 },
    'Expected a string at `ruleSet[1].rules[0].use[0].cache.version`.',
  ],
].map(([cache, message]) => {
  let buildStarted = false;
  return {
    description:
      'rejects invalid loader cache options ' + JSON.stringify(cache),
    options() {
      return {
        mode: 'development',
        context: path.join(import.meta.dirname, 'loader-cache-invalid-options'),
        entry: './index.js',
        module: {
          rules: [
            {
              test: /index\.js$/,
              use: [{ loader: './loader.mjs', cache }],
            },
          ],
        },
      };
    },
    async build(context) {
      buildStarted = true;
      await context.getCompiler().build();
    },
    check({ errors }) {
      expect(buildStarted).toBe(true);
      expect(errors).toHaveLength(1);
      expect(errors[0]).toBeInstanceOf(Error);
      expect(errors[0].message).toContain(message);
    },
  };
});
