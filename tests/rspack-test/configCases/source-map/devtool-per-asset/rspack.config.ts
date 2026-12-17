import { defineConfig, definePlugin } from '@rspack/cli';
import type { DevTool } from '@rspack/core';

const cases: {
  devtool: DevTool;
  js: boolean | 'cheap' | 'eval' | 'inline';
  css: boolean | 'inline' | 'hidden';
  embedded: boolean | 'nosources';
  modernModule?: boolean;
  futureDefaults?: boolean;
}[] = [
  {
    devtool: [{ type: 'javascript', use: 'source-map' }],
    js: true,
    css: false,
    embedded: false,
  },
  {
    devtool: [
      { type: 'css', use: 'source-map' },
      { type: 'javascript', use: false },
    ],
    js: false,
    css: true,
    embedded: false,
  },
  {
    devtool: [
      { type: 'javascript', use: 'source-map' },
      { type: 'css', use: 'inline-source-map' },
    ],
    js: true,
    css: 'inline',
    embedded: true,
  },
  {
    devtool: [
      { type: 'javascript', use: 'source-map' },
      { type: 'css', use: 'inline-nosources-cheap-source-map' },
    ],
    js: true,
    css: 'inline',
    embedded: 'nosources',
  },
  {
    devtool: [
      { type: 'javascript', use: 'eval-source-map' },
      { type: 'css', use: 'source-map' },
    ],
    js: 'eval',
    css: true,
    embedded: false,
  },
  {
    devtool: [{ type: 'all', use: 'source-map' }],
    js: true,
    css: true,
    embedded: false,
  },
  {
    devtool: [
      { type: 'all', use: 'source-map' },
      { type: 'javascript', use: false },
    ],
    js: false,
    css: true,
    embedded: false,
  },
  {
    devtool: [
      { type: 'all', use: 'source-map' },
      { type: 'css', use: 'inline-nosources-cheap-source-map' },
      { type: 'css', use: 'inline-nosources-cheap-source-map' },
    ],
    js: true,
    css: 'inline',
    embedded: 'nosources',
  },
  {
    devtool: [
      { type: 'javascript', use: 'eval-source-map' },
      { type: 'all', use: 'source-map' },
    ],
    js: true,
    css: true,
    embedded: false,
  },
  {
    devtool: [
      { type: 'css', use: 'source-map' },
      // @ts-expect-error CSS rejects eval in TypeScript and ignores it at runtime.
      { type: 'css', use: 'eval' },
      { type: 'all', use: 'eval-source-map' },
    ],
    js: 'eval',
    css: true,
    embedded: false,
  },
  {
    devtool: [{ type: 'all', use: 'eval-source-map' }],
    js: true,
    css: false,
    embedded: false,
    modernModule: true,
  },
  {
    devtool: [{ type: 'javascript', use: 'cheap-source-map' }],
    js: 'cheap',
    css: false,
    embedded: false,
  },
  {
    devtool: [
      { type: 'javascript', use: 'cheap-source-map' },
      { type: 'css', use: 'source-map' },
    ],
    js: 'cheap',
    css: true,
    embedded: false,
  },
  {
    devtool: [
      { type: 'javascript', use: 'inline-source-map' },
      { type: 'css', use: 'source-map' },
    ],
    js: 'inline',
    css: true,
    embedded: false,
  },
  {
    devtool: [{ type: 'javascript', use: 'inline-source-map' }],
    js: 'inline',
    css: false,
    embedded: false,
  },
  {
    devtool: [
      { type: 'css', use: 'nosources-source-map' },
      { type: 'css', use: 'source-map' },
    ],
    js: false,
    css: true,
    embedded: false,
  },
  {
    devtool: [{ type: 'all', use: 'source-map' }],
    futureDefaults: true,
    js: true,
    css: true,
    embedded: false,
  },
  {
    devtool: [
      { type: 'all', use: 'source-map' },
      { type: 'css', use: false },
    ],
    js: true,
    css: false,
    embedded: false,
  },
  {
    devtool: [
      { type: 'all', use: 'source-map' },
      { type: 'css', use: 'hidden-source-map' },
    ],
    js: true,
    css: 'hidden',
    embedded: false,
  },
  { devtool: 'source-map', js: true, css: true, embedded: false },
  { devtool: [], js: false, css: false, embedded: false },
];

export default defineConfig(
  cases.map(
    ({ devtool, js, css, embedded, modernModule, futureDefaults }, index) => {
      const jsFile = `bundle${index}.${modernModule ? 'mjs' : 'js'}`;
      const cssFile = `bundle${index}.css`;
      const useSourceMap =
        js === true || js === 'eval' || js === 'inline' || css === true;
      return {
        mode: 'development',
        target: 'web',
        experiments: { futureDefaults },
        devtool,
        output: {
          filename: jsFile,
          module: modernModule,
          cssFilename: cssFile,
          library: modernModule ? { type: 'modern-module' } : undefined,
        },
        optimization: modernModule ? { runtimeChunk: false } : undefined,
        ignoreWarnings: modernModule
          ? [/is not supported with .library.type: "modern-module"./]
          : undefined,
        module: {
          rules: [
            {
              test: /index\.js$/,
              loader: './check-source-map-loader.js',
              options: {
                sourceMap: useSourceMap,
                simpleSourceMap: js === 'cheap' || embedded === 'nosources',
              },
            },
            {
              test: /\.css$/,
              type: 'css',
              loader: './check-source-map-loader.js',
              options: { sourceMap: useSourceMap },
              oneOf: [
                { resourceQuery: '?text', parser: { exportType: 'text' } },
              ],
            },
          ],
        },
        plugins: [
          definePlugin((compiler) => {
            const queryAsset = 'extra.txt?name=.js';
            compiler.hooks.thisCompilation.tap(
              'CheckDevtool',
              (compilation) => {
                compilation.emitAsset(
                  queryAsset,
                  new compiler.rspack.sources.OriginalSource(
                    'extra',
                    'extra.txt',
                  ),
                );
              },
            );
            compiler.hooks.afterEmit.tap('CheckDevtool', (compilation) => {
              expect(Boolean(compilation.getAsset(`${jsFile}.map`))).toBe(
                js === true || js === 'cheap',
              );
              expect(Boolean(compilation.getAsset(`${cssFile}.map`))).toBe(
                css === true || css === 'hidden',
              );

              expect(
                Boolean(
                  compilation.getAsset(queryAsset)!.info.related?.sourceMap,
                ),
              ).toBe(typeof devtool === 'string');
              const jsSource = compilation.getAsset(jsFile)!.source.source();
              const cssSource = compilation.getAsset(cssFile)!.source.source();
              expect(String(jsSource).includes('//# sourceMappingURL=')).toBe(
                Boolean(js),
              );
              const embeddedCssMap = String(jsSource).match(
                /\/\*# sourceMappingURL=data:application\/json[^,]*,([\w+/=]+)\*\//,
              );
              expect(Boolean(embeddedCssMap)).toBe(Boolean(embedded));
              if (embeddedCssMap) {
                const map = JSON.parse(
                  Buffer.from(embeddedCssMap[1], 'base64').toString('utf8'),
                );
                expect(map.sources[0]).toMatch(/style\.css\b/);
                expect(map.mappings.includes(',')).toBe(
                  embedded !== 'nosources',
                );
                if (embedded === 'nosources') {
                  expect(map.sourcesContent).toBeUndefined();
                } else {
                  expect(map.sourcesContent).toEqual(expect.any(Array));
                }
              }
              expect(String(cssSource).includes('sourceMappingURL=')).toBe(
                Boolean(css) && css !== 'hidden',
              );
              expect(String(jsSource).includes('eval(')).toBe(js === 'eval');
              if (css === 'inline') {
                expect(
                  String(cssSource).match(/sourceMappingURL=/g),
                ).toHaveLength(1);
                const encodedMap = String(cssSource).match(
                  /sourceMappingURL=data:application\/json[^,]*,([^*]+)\*\//,
                )![1];
                const map = JSON.parse(
                  Buffer.from(encodedMap, 'base64').toString('utf8'),
                );
                expect(map.sources[0]).toMatch(/style\.css$/);
                expect(map.sourcesContent === undefined).toBe(
                  embedded === 'nosources',
                );
                expect(map.mappings.includes(',')).toBe(
                  embedded !== 'nosources',
                );
                const jsMap = compilation.getAsset(`${jsFile}.map`)!;
                const jsMapJson = JSON.parse(jsMap.source.source().toString());
                expect(jsMapJson.sourcesContent).toBeDefined();
                expect(jsMapJson.mappings).toContain(',');
              }
            });
          }),
        ],
      };
    },
  ),
);
