import { defineConfig, definePlugin } from '@rspack/cli';
import type { DevTool } from '@rspack/core';

const cases: {
  devtool: DevTool;
  js: boolean | 'eval';
  css: boolean | 'inline';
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
  { devtool: [], js: false, css: false },
];

export default defineConfig(
  cases.map(({ devtool, js, css }, index) => {
    const jsFile = `bundle${index}.js`;
    const cssFile = `bundle${index}.css`;
    return {
      mode: 'development',
      target: 'web',
      devtool,
      output: { cssFilename: cssFile },
      module: {
        rules: [
          {
            test: /index\.js$/,
            loader: './check-source-map-loader.js',
            options: { sourceMap: Boolean(js) },
          },
          {
            test: /\.css$/,
            type: 'css',
            loader: './check-source-map-loader.js',
            options: { sourceMap: css === true },
          },
        ],
      },
      plugins: [
        definePlugin((compiler) => {
          compiler.hooks.afterEmit.tap('CheckDevtool', (compilation) => {
            expect(Boolean(compilation.getAsset(`${jsFile}.map`))).toBe(
              js === true,
            );
            expect(Boolean(compilation.getAsset(`${cssFile}.map`))).toBe(
              css === true,
            );

            const jsSource = compilation.getAsset(jsFile)!.source.source();
            const cssSource = compilation.getAsset(cssFile)!.source.source();
            expect(String(jsSource).includes('sourceMappingURL=')).toBe(
              Boolean(js),
            );
            expect(String(cssSource).includes('sourceMappingURL=')).toBe(
              Boolean(css),
            );
            if (js === 'eval') {
              expect(String(jsSource)).toContain('eval(');
            }
            if (css === 'inline') {
              const encodedMap = String(cssSource).match(
                /sourceMappingURL=data:application\/json[^,]*,([^*]+)\*\//,
              )![1];
              const map = JSON.parse(
                Buffer.from(encodedMap, 'base64').toString('utf8'),
              );
              expect(map.sources[0]).toMatch(/style\.css$/);
              expect(map.sourcesContent).toBeUndefined();
            }
          });
        }),
      ],
    };
  }),
);
