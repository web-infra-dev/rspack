/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
  description: 'should keep a self-referencing CSS module separate from its importer',
  options(context) {
    return {
      context: context.getSource('./fixtures/css'),
      mode: 'production',
      entry: './self-reference',
      module: {
        rules: [
          {
            test: /\.css$/,
            type: 'css/module',
            parser: { namedExports: false },
            generator: { exportsOnly: true },
          },
        ],
      },
    };
  },
  check(stats) {
    const { modules } = stats.toJson({ all: false, modules: true, ids: true });
    const entry = modules.find(m => m.name === './self-reference.js');
    const css = modules.find(m => m.name === './self-reference.module.css');
    expect(css.chunks).toEqual(entry.chunks);
    expect(css.orphan).toBe(false);
  },
};
