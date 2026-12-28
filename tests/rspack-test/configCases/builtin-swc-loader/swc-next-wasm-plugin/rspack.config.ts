import { defineConfig, definePlugin } from '@rspack/cli';
import { SourceMapConsumer } from 'source-map';

const pluginPath = `${import.meta.dirname}/plugin.wasm`;
const marker = '__swcNextPluginMarker';

export default defineConfig({
  mode: 'development',
  devtool: 'source-map',
  entry: './index.ts',
  output: { filename: 'bundle.js' },
  module: {
    rules: [
      {
        test: /\.ts$/,
        loader: 'builtin:swc-next-loader',
        options: {
          detectSyntax: 'auto',
          jsc: {
            experimental: {
              plugins: ['first', 'second'].map((name) => [pluginPath, {
                severity: 'Warning',
                message: `${name} SWC Next Wasm plugin`,
                span: { start: 0, end: 5 },
                labels: [],
              }]),
            },
          },
        },
      },
    ],
  },
  plugins: [
    definePlugin((compiler) => {
      compiler.hooks.afterEmit.tapPromise('CheckPluginSourceMap', async (compilation) => {
        const code = compilation.getAsset('bundle.js')!.source.source().toString();
        const offset = code.indexOf(marker);
        expect(offset).toBeGreaterThanOrEqual(0);
        const lines = code.slice(0, offset).split('\n');
        const map = compilation.getAsset('bundle.js.map')!.source.source().toString();
        await SourceMapConsumer.with(map, null, (consumer) => {
          const original = consumer.originalPositionFor({
            line: lines.length,
            column: lines.at(-1)!.length,
          });
          expect(original.source?.endsWith('/index.ts')).toBe(true);
          expect(original.line).toBe(2);
          expect(original.column).toBe(6);
        });
      });
    }),
  ],
});
