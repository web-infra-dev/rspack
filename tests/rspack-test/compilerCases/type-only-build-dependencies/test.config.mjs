/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  name: 'type-only-build-dependencies',
  description: 'should only resolve runtime requests in TypeScript build dependencies',
  options: (context) => ({
    entry: 'data:text/javascript,export default 1',
    experiments: { newCache: true },
    cache: {
      type: 'persistent',
      buildDependencies: [context.getSource('build-input.ts')],
      storage: { type: 'filesystem', directory: context.getDist('cache') },
    },
    infrastructureLogging: { level: 'none' },
  }),
  compiler(context, compiler) {
    const warnings = [];
    compiler.hooks.infrastructureLog.tap('Test', (name, type, args) => {
      if (name === 'rspack.cache/rspack.FileSystemInfo' && type === 'warn') {
        warnings.push(args[0]);
      }
    });
    context.setValue('warnings', warnings);
  },
  async check({ context }) {
    await context.getCompiler().close();
    expect(context.getValue('warnings')).toEqual([
      expect.stringContaining("BuildDependencies: can't resolve @example/runtime"),
    ]);
  },
};
