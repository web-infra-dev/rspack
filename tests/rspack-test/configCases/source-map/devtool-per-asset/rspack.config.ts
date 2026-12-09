import { defineConfig, definePlugin } from '@rspack/cli';
import type { DevTool } from '@rspack/core';

const cases: {
  devtool: DevTool;
  js: boolean | 'cheap' | 'eval' | 'inline';
  css: boolean | 'inline';
  modernModule?: boolean;
}[] = [
  {
    devtool: [{ type: 'javascript', use: 'source-map' }],
    js: true,
    css: false,
  },
  {
    devtool: [
      { type: 'css', use: 'source-map' },
      { type: 'javascript', use: false },
    ],
    js: false,
    css: true,
  },
  {
    devtool: [
      { type: 'javascript', use: 'source-map' },
      { type: 'css', use: 'inline-nosources-cheap-source-map' },
    ],
    js: true,
    css: 'inline',
  },
  {
    devtool: [
      { type: 'javascript', use: 'eval-source-map' },
      { type: 'css', use: 'source-map' },
    ],
    js: 'eval',
    css: true,
  },
  { devtool: [{ type: 'all', use: 'source-map' }], js: true, css: true },
  {
    devtool: [
      { type: 'all', use: 'source-map' },
      { type: 'javascript', use: false },
    ],
    js: false,
    css: true,
  },
  {
    devtool: [
      { type: 'all', use: 'source-map' },
      { type: 'css', use: 'inline-nosources-cheap-source-map' },
      { type: 'css', use: 'inline-nosources-cheap-source-map' },
    ],
    js: true,
    css: 'inline',
  },
  {
    devtool: [
      { type: 'javascript', use: 'eval-source-map' },
      { type: 'all', use: 'source-map' },
    ],
    js: true,
    css: true,
  },
  {
    devtool: [
      { type: 'css', use: 'source-map' },
      { type: 'css', use: 'eval' },
      { type: 'all', use: 'eval-source-map' },
    ],
    js: 'eval',
    css: true,
  },
  {
    devtool: [{ type: 'all', use: 'eval-source-map' }],
    js: true,
    css: false,
    modernModule: true,
  },
  {
    devtool: [{ type: 'javascript', use: 'cheap-source-map' }],
    js: 'cheap',
    css: false,
  },
  {
    devtool: [
      { type: 'javascript', use: 'cheap-source-map' },
      { type: 'css', use: 'source-map' },
    ],
    js: 'cheap',
    css: true,
  },
  {
    devtool: [{ type: 'javascript', use: 'inline-source-map' }],
    js: 'inline',
    css: false,
  },
  { devtool: [], js: false, css: false },
];

export default defineConfig(
  cases.map(({ devtool, js, css, modernModule }, index) => {
    const jsFile = `bundle${index}.${modernModule ? 'mjs' : 'js'}`;
    const cssFile = `bundle${index}.css`;
    const useSourceMap =
      js === true || js === 'eval' || js === 'inline' || css === true;
    return {
      mode: 'development',
      target: 'web',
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
              simpleSourceMap: js === 'cheap' || css === 'inline',
              emitAuxiliaryAsset: true,
            },
          },
          {
            test: /\.css$/,
            type: 'css',
            loader: './check-source-map-loader.js',
            options: { sourceMap: useSourceMap },
            oneOf: [{ resourceQuery: '?text', parser: { exportType: 'text' } }],
          },
        ],
      },
      plugins: [
        definePlugin((compiler) => {
          compiler.hooks.afterEmit.tap('CheckDevtool', (compilation) => {
            expect(Boolean(compilation.getAsset(`${jsFile}.map`))).toBe(
              js === true || js === 'cheap',
            );
            expect(Boolean(compilation.getAsset(`${cssFile}.map`))).toBe(
              css === true,
            );

            const auxiliaryAsset = compilation.getAsset(
              'loader-output.txt?name=.js',
            )!;
            expect(auxiliaryAsset.source.source().toString()).toBe(
              'loader output',
            );
            expect(auxiliaryAsset.info.related?.sourceMap).toBeUndefined();
            const filenameMap = auxiliaryAsset.source.map();
            expect(Boolean(filenameMap)).toBe(Boolean(js || css));
            if (filenameMap) {
              expect(filenameMap.sources[0]).toMatch(/index\.js$/);
            }

            for (const filename of [
              'loader-map-object.txt',
              'loader-map-json.txt',
            ]) {
              const map = compilation.getAsset(filename)!.source.map();
              expect(Boolean(map)).toBe(useSourceMap);
              if (map) {
                expect(map.sources[0]).toMatch(/index\.js$/);
              }
            }
            const jsSource = compilation.getAsset(jsFile)!.source.source();
            const cssSource = compilation.getAsset(cssFile)!.source.source();
            expect(String(jsSource).includes('//# sourceMappingURL=')).toBe(
              Boolean(js),
            );
            const embeddedCssMap = String(jsSource).match(
              /\/\*# sourceMappingURL=data:application\/json[^,]*,([\w+/=]+)\*\//,
            );
            expect(Boolean(embeddedCssMap)).toBe(css === 'inline');
            if (embeddedCssMap) {
              const map = JSON.parse(
                Buffer.from(embeddedCssMap[1], 'base64').toString('utf8'),
              );
              expect(map.sources[0]).toMatch(/style\.css\b/);
              expect(map.sourcesContent).toBeUndefined();
            }
            expect(String(cssSource).includes('sourceMappingURL=')).toBe(
              Boolean(css),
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
              expect(map.sourcesContent).toBeUndefined();
              expect(map.mappings).not.toContain(',');
              const jsMap = compilation.getAsset(`${jsFile}.map`)!;
              const jsMapJson = JSON.parse(jsMap.source.source().toString());
              expect(jsMapJson.sourcesContent).toBeDefined();
              expect(jsMapJson.mappings).toContain(',');
            }
          });
        }),
      ],
    };
  }),
);
