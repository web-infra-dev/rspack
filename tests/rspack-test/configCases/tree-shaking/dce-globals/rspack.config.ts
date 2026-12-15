import { defineConfig, definePlugin } from '@rspack/cli';
import { DefinePlugin, NormalModule, ProvidePlugin } from '@rspack/core';

export default defineConfig({
  target: 'node',
  devtool: 'source-map',
  externals: ['source-map'],
  externalsType: 'commonjs',
  optimization: {
    nodeEnv: false,
    minimize: false,
    concatenateModules: false,
    inlineExports: false,
  },
  plugins: [
    new DefinePlugin({
      DEBUG: false,
      'env.mode': '"production"',
      COUNT: '0x10',
      PAD: JSON.stringify('x'.repeat(256)),
    }),
    new ProvidePlugin({
      provided: './side.cjs',
      skipped: './missing-provided.cjs',
    }),
    definePlugin((compiler) => {
      compiler.hooks.done.tap('dce-globals', (stats) => {
        const subject = Array.from(stats.compilation.modules).find(
          (m) =>
            m instanceof NormalModule && m.resource?.endsWith('subject.mjs'),
        );
        expect(subject?.originalSource()?.source().toString()).toContain(
          'env.mode + marker()',
        );
        const { chunks, modules } = stats.toJson({
          all: false,
          chunks: true,
          modules: true,
          reasons: true,
          groupReasonsByOrigin: false,
        });
        expect(chunks).toHaveLength(1);
        const side = modules?.find((m) => m.name === './side.cjs');
        expect(
          side?.reasons
            ?.filter((r) => r.type === 'provided')
            .map((r) => r.moduleName)
            .sort(),
        ).toEqual(['./fallback.mjs', './subject.mjs']);
      });
    }),
  ],
});
