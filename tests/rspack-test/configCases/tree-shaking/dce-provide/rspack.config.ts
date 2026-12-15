import { defineConfig, definePlugin } from '@rspack/cli';
import { DefinePlugin, ProvidePlugin } from '@rspack/core';

export default defineConfig({
  target: 'node',
  devtool: 'source-map',
  optimization: { minimize: false, concatenateModules: false },
  plugins: [
    new ProvidePlugin({
      first: './first.cjs',
      'tools.run': ['./second.cjs', 'run'],
      skipped: './missing-provide.cjs',
    }),
    new DefinePlugin({ DEBUG: false, TEXT: 'skipped' }),
    new ProvidePlugin({ last: './last.cjs' }),
    definePlugin((compiler) => {
      compiler.hooks.done.tap('dce-provide', (stats) => {
        const { chunks, modules } = stats.toJson({
          all: false,
          chunks: true,
          modules: true,
          reasons: true,
          groupReasonsByOrigin: false,
        });
        expect(chunks).toHaveLength(1);
        const last = modules?.find((m) => m.name === './last.cjs');
        expect(last?.reasons).toEqual(
          expect.arrayContaining([
            expect.objectContaining({
              type: 'provided',
              moduleName: './subject.mjs',
            }),
          ]),
        );
      });
    }),
  ],
});
