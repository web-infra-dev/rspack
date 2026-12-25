import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';
import { SourceMapConsumer } from 'source-map';

const first = 'globalThis.text = "😀"; globalThis.first = 1;';
const second = 'globalThis.second = 2;';
const descending = 'abc();after();';
const duplicate = 'abc; exact();';
const original = [first, second, descending, duplicate].join('\n');

async function checkSourceMap(code: string, mapJson: string, columns: boolean) {
  const [generatedLine] = code.split('\n', 1);
  const map = JSON.parse(mapJson);
  expect(map.ignoreList).toBeUndefined();
  await SourceMapConsumer.with(map, null, (consumer) => {
    expect(consumer.sources).toEqual([
      expect.stringMatching(/unused\.js$/),
      expect.stringMatching(/original\.js$/),
      expect.stringMatching(/original\.js$/),
    ]);
    expect(map.sourcesContent).toEqual(['', original, original]);
    const [, source] = consumer.sources;
    expect(consumer.sourceContentFor(source)).toBe(original);
    if (!columns) {
      // The minifier emits a single line. Keep its first mapped location.
      expect(map.names).toEqual([]);
      expect(map.mappings).toBe('ACAA');
      expect(consumer.originalPositionFor({ line: 1, column: 0 })).toEqual({
        source,
        line: 1,
        column: 0,
        name: null,
      });
      return;
    }
    expect(map.names.slice(0, 2)).toEqual(['inner', 'unusedName']);

    const position = (token: string) => {
      const column = generatedLine.indexOf(token);
      expect(column).toBeGreaterThanOrEqual(0);
      return consumer.originalPositionFor({ line: 1, column });
    };
    expect(position('unmapped').source).toBeNull();
    expect(position('gap').source).toBeNull();
    // The first token on input line 2 starts at column 5. Earlier queries
    // clamp to it, and later queries keep its original column and name.
    expect(position('globalThis')).toMatchObject({
      source,
      line: 1,
      column: 0,
      name: 'inner',
    });
    expect(position('first')).toMatchObject({
      source,
      line: 1,
      column: 0,
      name: 'inner',
    });
    expect(position('after')).toMatchObject({ source, line: 3, column: 5 });
    expect(position('exact')).toMatchObject({ source, line: 4, column: 3 });
    expect(position('second')).toMatchObject({
      source,
      line: 2,
      column: 0,
    });
  });
}

export default defineConfig(
  (['source-map', 'cheap-module-source-map'] as const).map((devtool) => {
    const filename = `minifier-input-${devtool}.js`;
    const input = new rspack.sources.SourceMapSource(
      ['unmapped();', first, 'gap();', second, descending, duplicate].join(
        '\n',
      ),
      filename,
      {
        version: 3,
        file: filename,
        sources: ['unused.js', 'original.js', 'original.js'],
        sourcesContent: ['', original, original],
        ignoreList: [2],
        names: ['inner', 'unusedName'],
        // Input lines 2 and 4 use different IDs for the same source.
        // Line 5 has columns [0, 10, 5]; the query at 6 takes column 5.
        // Line 6 repeats column 5, mapping to 3 then 5; an exact hit takes 3.
        mappings: ';KCAAA;;ACCA;AACA,UAAU,LAAL;AACL,UAAU,LAAP,AAAE',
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
                    devtool === 'source-map',
                  ),
              );
            },
          );
        }),
      ],
    };
  }),
);
