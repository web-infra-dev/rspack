/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
  description:
    'should distinguish standalone copies from nested members in stats',
  options(context) {
    return {
      context: context.getSource(
        './configCases/concatenate-modules/independent-entry-copies',
      ),
      mode: 'production',
      // In a, mid absorbs step and counter. The other entries keep both factories.
      entry: {
        a: './require-mid',
        b: './require-suffix?b',
        c: './require-suffix?c',
        d: './require-suffix?b',
      },
      optimization: { minimize: false, splitChunks: false, chunkIds: 'named' },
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
    const step = modules.find(m => m.name === './step.js');
    const counter = modules.find(m => m.name === './counter.js');
    expect(step.chunks).toEqual(['b', 'c', 'd']);
    expect(step.orphan).toBe(false);
    expect(counter.orphan).toBe(false);
    expect(read(false).find(m => m.name === step.name)).toBeDefined();

    const group = modules.find(m => m.name === './mid.js + 2 modules');
    const nested = group.modules.find(m => m.name === step.name);
    expect(nested.orphan).toBe(true);
    expect(group.chunks).toEqual(['a']);
  },
};
