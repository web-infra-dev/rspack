import { readFileSync } from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

// More than double in size after escaping, so workers can finish only a prefix.
const contents = Array.from(
  { length: 24 },
  (_, i) => i + ' "😀\\\n\t\u0000\u000b'.repeat(2048),
);
const sourceRoot = 'https://example.com/src/';

function makeCase(from: string, to: string, entries = contents) {
  // Hash offsets follow escaped and multibyte text.
  const sourcesContent = [null, ...entries.map((s) => s + from), '', null];
  return {
    from,
    to,
    map: {
      version: 3,
      file: from ? `large.${from}.js` : 'large.js',
      sources: sourcesContent.map((_, i) => 'input-' + i + '.js'),
      sourcesContent,
      names: ['foo', 'bar"\\'],
      mappings: 'AAAA',
    },
  };
}

const cases = [
  makeCase('', ''),
  // Low-escape entries span multiple batches and exercise ordered merges.
  makeCase('ccddee11', '23456789', [
    ...Array.from({ length: 24 }, (_, i) => i + 'a'.repeat(192 * 1024)),
    ...contents,
  ]),
  // An oversized entry must be written directly. Include ordinary chunks
  // and escape-heavy chunks on either side of the batch boundary.
  makeCase('aabbccdd', '12345678', [
    'a'.repeat(512 * 1024),
    ...contents,
    'x'.repeat(4 * 1024 * 1024 + 1),
    'b'.repeat(512 * 1024),
  ]),
  makeCase('bbccddee', '123456789abc'),
];

export default defineConfig({
  mode: 'development',
  devtool: false,
  optimization: { realContentHash: true },
  entry: {},
  plugins: [
    new rspack.SourceMapDevToolPlugin({
      filename: '[file].map',
      moduleFilenameTemplate: '[resource-path]',
      sourceRoot,
      debugIds: true,
      ignoreList: [/input-2\.js$/],
    }),
    definePlugin((compiler) => {
      compiler.hooks.thisCompilation.tap('Test', (compilation) => {
        rspack.optimize.RealContentHashPlugin.getCompilationHooks(
          compilation,
        ).updateHash.tap(
          'Test',
          (_, hash) => cases.find((c) => c.from === hash)?.to,
        );
        compilation.hooks.processAssets.tap(
          {
            name: 'Test',
            stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
          },
          () => {
            for (const { map, from } of cases) {
              compilation.emitAsset(
                map.file,
                new rspack.sources.SourceMapSource(
                  '0;',
                  map.file,
                  JSON.stringify(map),
                ),
                from ? { contenthash: from } : {},
              );
            }
          },
        );
      });
      compiler.hooks.afterEmit.tap('Test', (compilation) => {
        for (const { map, from, to } of cases) {
          const name = map.file.replace(from, to) + '.map';
          const json = readFileSync(
            path.join(compiler.outputPath, name),
            'utf8',
          );
          const { debugId } = JSON.parse(json);
          expect(debugId).toBeTruthy();
          const expected = JSON.stringify({
            ...map,
            sourceRoot,
            debugId,
            ignoreList: [2],
          });
          expect(json).toBe(from ? expected.replaceAll(from, to) : expected);
          const source = compilation.getAsset(name)!.source;
          expect(source.source().toString()).toBe(json);
          expect(source.size()).toBe(Buffer.byteLength(json));
        }
      });
    }),
  ],
});
