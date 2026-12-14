import { readFileSync } from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const contents = Array.from(
  { length: 24 },
  (_, i) => i + ' "😀\\\n\t\u0000'.repeat(2048),
);
const sourcesContent = [null, ...contents, '', null];
const sources = sourcesContent.map((_, i) => 'input-' + i + '.js');
const input = {
  version: 3,
  file: 'large.js',
  sources,
  sourcesContent,
  names: ['foo', 'bar"\\'],
  mappings: 'AAAA',
};
const sourceRoot = 'https://example.com/src/';

export default defineConfig({
  mode: 'development',
  devtool: false,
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
        compilation.hooks.processAssets.tap(
          {
            name: 'Test',
            stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
          },
          () => {
            compilation.emitAsset(
              input.file,
              new rspack.sources.SourceMapSource(
                '0;',
                input.file,
                JSON.stringify(input),
              ),
            );
          },
        );
      });
      compiler.hooks.afterEmit.tap('Test', (compilation) => {
        const json = readFileSync(
          path.join(compiler.outputPath, 'large.js.map'),
          'utf8',
        );
        const map = JSON.parse(json);
        expect(map.debugId).toBeTruthy();
        expect(json).toBe(
          JSON.stringify({
            ...input,
            sourceRoot,
            debugId: map.debugId,
            ignoreList: [2],
          }),
        );
        expect(compilation.getAsset('large.js.map')!.source.size()).toBe(
          Buffer.byteLength(json),
        );
      });
    }),
  ],
});
