import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { DefinePlugin, NormalModule } from '@rspack/core';

export default defineConfig({
  devtool: 'source-map',
  target: 'node',
  externals: ['source-map'],
  externalsType: 'commonjs',
  optimization: {
    minimize: false,
    concatenateModules: false,
    inlineExports: false,
  },
  plugins: [
    new DefinePlugin({
      RUN: 'bar',
      INVALID: '1 2 3',
      FACTOR: '1 + 2',
      FIRST: 'Math.E',
      'Math.E': '0',
      LOAD: "(\nimport('./from-define.js')\n)",
      DEAD_LOAD: "import('./missing-from-define.js')",
      'OPTIONS.handler': 'bar',
      'OPTIONS.enabled': true,
      TEXT: "'a\\x62'",
      COUNT: '0x10',
      FLAG: false,
      EMPTY: null,
      LAZY_PATH: JSON.stringify('./from-define.js'),
      READ_HIDDEN: 'eval("hidden()")',
    }),
    new DefinePlugin({ SECOND: 'bar' }),
    definePlugin((compiler) => {
      compiler.hooks.done.tap('local-dce-define', (stats) => {
        const result = stats.toJson({
          all: false,
          chunks: true,
          modules: true,
          reasons: true,
          groupReasonsByOrigin: false,
        });
        expect(result.chunks).toHaveLength(2);
        const lazy = result.modules?.find((m) => m.name === './from-define.js');
        const referenced = result.modules?.find((m) => m.name === './eval.js');
        expect(referenced?.reasons).toEqual(
          expect.arrayContaining([
            expect.objectContaining({
              moduleName: './literal.js',
              type: 'esm import specifier',
              loc: '11:47-53',
            }),
          ]),
        );
        expect(lazy?.reasons).toEqual(
          expect.arrayContaining([
            expect.objectContaining({
              moduleName: './literal.js',
              type: 'import()',
            }),
          ]),
        );
        const literal = [...stats.compilation.modules].find(
          (m) =>
            m instanceof NormalModule &&
            path.basename(m.resource) === 'literal.js',
        );
        // A shared root with OPTIONS.handler must not reparse this module.
        expect(literal?.originalSource()?.source().toString()).toContain(
          'import(LAZY_PATH)',
        );
      });
    }),
  ],
});
