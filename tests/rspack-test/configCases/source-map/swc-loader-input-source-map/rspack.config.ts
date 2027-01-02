import { defineConfig, definePlugin } from '@rspack/cli';
import { SourceMapConsumer } from 'source-map';

const marker = '__swcInputMapMarker';
const configuredMap = JSON.stringify({
  version: 3,
  sources: ['configured.ts'],
  sourcesContent: ['\n\nglobalThis.__swcInputMapMarker = 42;\n'],
  names: [],
  mappings: 'AAEA',
});

const cases = [
  {
    name: 'upstream',
    extractSourceMap: true,
    inputSourceMap: configuredMap,
    expectedSource: 'upstream.ts',
  },
  {
    name: 'upstream-with-disabled-input-option',
    extractSourceMap: true,
    inputSourceMap: false,
    expectedSource: 'upstream.ts',
  },
  {
    name: 'configured',
    extractSourceMap: false,
    inputSourceMap: configuredMap,
    expectedSource: 'configured.ts',
  },
  {
    name: 'configured-auto',
    extractSourceMap: false,
    inputSourceMap: true,
    expectedSource: 'upstream.ts',
  },
  {
    name: 'last-directive',
    entry: './inline.js',
    extractSourceMap: false,
    inputSourceMap: true,
    expectedSource: 'inline.ts',
  },
  {
    name: 'implicit-sidecar',
    entry: './sidecar.js',
    extractSourceMap: false,
    inputSourceMap: true,
    expectedSource: 'sidecar.ts',
  },
  {
    name: 'devtool-disabled',
    extractSourceMap: true,
    inputSourceMap: 'invalid JSON',
  },
];

export default defineConfig(
  cases.map(
    ({
      name,
      entry = './index.js',
      extractSourceMap,
      inputSourceMap,
      expectedSource,
    }) => ({
      entry,
      mode: 'development',
      devtool: expectedSource ? 'source-map' : false,
      output: { filename: `${name}.js` },
      module: {
        rules: [
          {
            test: /\.js$/,
            extractSourceMap,
            loader: 'builtin:swc-loader',
            options: { inputSourceMap },
          },
        ],
      },
      plugins: [
        definePlugin((compiler) => {
          compiler.hooks.afterEmit.tapPromise(
            'CheckSwcInputSourceMap',
            async (compilation) => {
              const asset = compilation.getAsset(`${name}.js.map`);
              if (!expectedSource) {
                expect(asset).toBeUndefined();
                return;
              }
              expect(asset).toBeDefined();
              const code = compilation
                .getAsset(`${name}.js`)!
                .source.source()
                .toString();
              const offset = code.indexOf(marker);
              expect(offset).toBeGreaterThanOrEqual(0);
              const lines = code.slice(0, offset).split('\n');
              const position = {
                line: lines.length,
                column: lines.at(-1)!.length,
              };
              await SourceMapConsumer.with(
                asset!.source.source().toString(),
                null,
                (map) => {
                  const original = map.originalPositionFor(position);
                  expect(original.source?.split('/').at(-1)).toBe(
                    expectedSource,
                  );
                  expect(original.line).toBe(3);
                },
              );
            },
          );
        }),
      ],
    }),
  ),
);
