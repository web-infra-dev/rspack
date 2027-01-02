/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
  description: 'should keep standalone copies of concatenated modules visible',
  options(context) {
    return {
      context: context.getSource('./fixtures/esm'),
      mode: 'production',
      // a.js can join abc in one runtime, but has two importers in the other.
      entry: {
        single: './abc',
        shared: ['./abc?first', './abc?second'],
      },
      optimization: { inlineExports: false, splitChunks: false, chunkIds: 'named' },
    };
  },
  check(stats) {
    const read = orphanModules =>
      stats.toJson({
        all: false,
        modules: true,
        ids: true,
        nestedModules: true,
        orphanModules,
      }).modules;

    const modules = read(true);
    const isA = m => m.name === './a.js';
    const standalone = modules.find(isA);
    expect(standalone.chunks).toEqual(['shared']);
    expect(standalone.orphan).toBe(false);
    expect(read(false).find(isA)).toBeDefined();

    const group = modules.find(m => m.name === './abc.js + 3 modules');
    expect(group.chunks).toEqual(['single']);
    expect(group.modules.find(isA).orphan).toBe(true);
  },
};
