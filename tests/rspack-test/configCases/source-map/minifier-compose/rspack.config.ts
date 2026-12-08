import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';
import { SourceMapConsumer } from 'source-map';

const first = 'globalThis.text = "😀"; globalThis.first = 1;';
const second = 'globalThis.second = 2;';
const original = [first, second].join('\n');

async function checkSourceMap(code: string, mapJson: string) {
  const [generatedLine] = code.split('\n', 1);
  const map = JSON.parse(mapJson);
  expect(map.ignoreList).toBeUndefined();
  await SourceMapConsumer.with(map, null, (consumer) => {
    expect(consumer.sources).toEqual([expect.stringMatching(/original\.js$/)]);
    const [source] = consumer.sources;
    expect(consumer.sourceContentFor(source)).toBe(original);

    const position = (token: string) => {
      const column = generatedLine.indexOf(token);
      expect(column).toBeGreaterThanOrEqual(0);
      return consumer.originalPositionFor({ line: 1, column });
    };
    expect(position('unmapped').source).toBeNull();
    expect(position('gap').source).toBeNull();
    expect(position('globalThis').name).toBe('globalThis');
    expect(position('first')).toMatchObject({
      source,
      line: 1,
      column: first.indexOf('first'),
    });
    expect(position('second')).toMatchObject({
      source,
      line: 2,
      column: second.indexOf('second'),
    });
  });
}

export default defineConfig(
  (['source-map', 'cheap-module-source-map'] as const).map((devtool) => {
    const filename = `minifier-input-${devtool}.js`;
    const input = new rspack.sources.SourceMapSource(
      ['unmapped();', first, 'gap();', second].join('\n'),
      filename,
      {
        version: 3,
        file: filename,
        sources: ['unused.js', 'original.js', 'original.js'],
        sourcesContent: ['', original, original],
        ignoreList: [2],
        names: [],
        // Input lines 2 and 4 use different IDs for the same source.
        mappings: ';ACAA;;ACCA',
      },
    );
    return {
      devtool,
      entry: {},
      optimization: {
        minimize: true,
        minimizer: [
          new rspack.SwcJsMinimizerRspackPlugin({
            minimizerOptions: { compress: false, mangle: false },
          }),
        ],
      },
      plugins: [
        definePlugin((compiler) => {
          compiler.hooks.thisCompilation.tap(
            'MinifierCompose',
            (compilation) => {
              compilation.hooks.processAssets.tap(
                {
                  name: 'MinifierCompose',
                  stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
                },
                () => compilation.emitAsset(filename, input),
              );
              compilation.hooks.processAssets.tapPromise(
                {
                  name: 'MinifierCompose',
                  stage: rspack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
                },
                (assets) =>
                  checkSourceMap(
                    assets[filename].source().toString(),
                    assets[filename + '.map'].source().toString(),
                  ),
              );
            },
          );
        }),
      ],
    };
  }),
);
