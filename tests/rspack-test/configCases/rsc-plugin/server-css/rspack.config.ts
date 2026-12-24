import { defineConfig, definePlugin } from '@rspack/cli';
import { type Compilation, experiments } from '@rspack/core';
import path from 'node:path';

const { createPlugins, Layers } = experiments.rsc;
const { ServerPlugin, ClientPlugin } = createPlugins();

const ssrEntry = path.join(import.meta.dirname, 'src/framework/entry.ssr.js');
const rscEntry = path.join(import.meta.dirname, 'src/framework/entry.rsc.js');
const rootPath = path.join(import.meta.dirname, 'src/Root.js');
const page1Path = path.join(import.meta.dirname, 'src/pages/Page1.js');
const page1NestedPath = path.join(
  import.meta.dirname,
  'src/pages/Page1Nested.js',
);
const page2Path = path.join(import.meta.dirname, 'src/pages/Page2.js');

const swcLoaderRule = {
  test: /\.jsx?$/,
  use: [
    {
      loader: 'builtin:swc-loader',
      options: {
        detectSyntax: 'auto',
        jsc: {
          transform: {
            react: {
              runtime: 'automatic',
            },
          },
        },
        rspackExperiments: {
          reactServerComponents: true,
        },
      },
    },
  ],
};

const cssRule = {
  test: /\.css$/,
  type: 'css/auto',
};

function readAsset(compilation: Compilation, file: string) {
  return compilation.getAsset(file)!.source.source().toString();
}

function findCssAsset(compilation: Compilation, marker: string) {
  const cssAsset = compilation
    .getAssets()
    .filter(({ name }) => name.endsWith('.css'))
    .find(({ source }) => source.source().toString().includes(marker));
  expect(cssAsset).toBeDefined();
  return cssAsset!.name;
}

export default defineConfig([
  {
    mode: 'development',
    target: 'node',
    entry: {
      main: {
        import: ssrEntry,
      },
    },
    resolve: {
      extensions: ['...', '.ts', '.tsx', '.jsx'],
    },
    module: {
      rules: [
        cssRule,
        swcLoaderRule,
        {
          resource: ssrEntry,
          layer: Layers.ssr,
        },
        {
          resource: rscEntry,
          layer: Layers.rsc,
          resolve: {
            conditionNames: ['react-server', '...'],
          },
        },
        {
          issuerLayer: Layers.rsc,
          resolve: {
            conditionNames: ['react-server', '...'],
          },
        },
      ],
    },
    plugins: [
      new ServerPlugin({
        onManifest(manifest) {
          const mainEntry = manifest.main;
          expect(mainEntry).toBeDefined();
          expect(mainEntry.entryJsFiles.length).toBe(1);

          expect(mainEntry.entryCssFiles[rootPath]).toBeUndefined();

          expect(mainEntry.entryCssFiles[page1Path]).toBeDefined();
          expect(mainEntry.entryCssFiles[page1Path].length).toBe(2);
          for (const file of mainEntry.entryCssFiles[page1Path]) {
            expect(file).toMatch(/\.css$/);
          }

          expect(mainEntry.entryCssFiles[page1NestedPath]).toBeDefined();
          expect(mainEntry.entryCssFiles[page1NestedPath].length).toBe(1);
          expect(mainEntry.entryCssFiles[page1NestedPath][0]).toMatch(/\.css$/);

          expect(mainEntry.entryCssFiles[page2Path]).toBeDefined();
          expect(mainEntry.entryCssFiles[page2Path].length).toBe(2);
          for (const file of mainEntry.entryCssFiles[page2Path]) {
            expect(file).toMatch(/\.css$/);
          }

          const sharedBetweenPage1AndPage2 = mainEntry.entryCssFiles[
            page1Path
          ].filter((file) => mainEntry.entryCssFiles[page2Path].includes(file));
          expect(sharedBetweenPage1AndPage2.length).toBe(1);
          expect(mainEntry.entryCssFiles[page1NestedPath]).not.toContain(
            sharedBetweenPage1AndPage2[0],
          );
          expect(mainEntry.entryCssFiles[page1Path]).not.toContain(
            mainEntry.entryCssFiles[page1NestedPath][0],
          );
          expect(mainEntry.entryCssFiles[page2Path]).not.toContain(
            mainEntry.entryCssFiles[page1NestedPath][0],
          );
        },
      }),
    ],
    optimization: {
      moduleIds: 'named',
      chunkIds: 'named',
    },
  },
  {
    mode: 'development',
    target: 'web',
    entry: {
      main: {
        import: './src/framework/entry.client.js',
      },
    },
    resolve: {
      extensions: ['...', '.ts', '.tsx', '.jsx'],
    },
    module: {
      rules: [cssRule, swcLoaderRule],
    },
    output: {
      filename: 'client/[name].js',
    },
    plugins: [
      new ClientPlugin(),
      definePlugin((compiler) => {
        compiler.hooks.done.tap('AssertServerCssChunking', (stats) => {
          const { compilation } = stats;
          const entrypoint = compilation.entrypoints.get('main')!;
          const entryCssFiles = entrypoint
            .getFiles()
            .filter((file) => file.endsWith('.css'));
          expect(entryCssFiles.length).toBeGreaterThan(0);

          const rootCssFile = findCssAsset(compilation, 'root-server-css');
          expect(entryCssFiles).toContain(rootCssFile);
          expect(readAsset(compilation, rootCssFile)).toContain(
            'root-server-css',
          );

          const sharedCssFile = findCssAsset(compilation, 'shared-server-css');
          expect(entryCssFiles).toContain(sharedCssFile);
          expect(readAsset(compilation, sharedCssFile)).toContain(
            'shared-server-css',
          );
          expect(readAsset(compilation, sharedCssFile)).toContain(
            'shared-nested-server-css',
          );

          const serverEntrySharedCssFile = findCssAsset(
            compilation,
            'server-entry-shared-css',
          );
          expect(entryCssFiles).not.toContain(serverEntrySharedCssFile);

          const page1CssFile = findCssAsset(compilation, 'page-one-css');
          const page1Css = readAsset(compilation, page1CssFile);
          expect(page1CssFile).not.toBe(rootCssFile);
          expect(page1CssFile).not.toBe(serverEntrySharedCssFile);
          expect(entryCssFiles).not.toContain(page1CssFile);
          expect(page1Css).toContain('page-one-css');
          expect(page1Css).toContain('page-one-child-css');
          expect(page1Css).not.toContain('server-entry-shared-css');
          expect(page1Css).not.toContain('shared-server-css');
          expect(page1Css).not.toContain('shared-nested-server-css');
          expect(page1Css).not.toContain('page-one-nested-css');
          expect(page1Css).not.toContain('page-two-css');
          expect(page1Css).not.toContain('page-two-child-css');

          const page1NestedCssFile = findCssAsset(
            compilation,
            'page-one-nested-css',
          );
          const page1NestedCss = readAsset(compilation, page1NestedCssFile);
          expect(page1NestedCssFile).not.toBe(rootCssFile);
          expect(page1NestedCssFile).not.toBe(page1CssFile);
          expect(entryCssFiles).not.toContain(page1NestedCssFile);
          expect(page1NestedCss).toContain('page-one-nested-css');
          expect(page1NestedCss).not.toContain('page-one-css');
          expect(page1NestedCss).not.toContain('page-one-child-css');
          expect(page1NestedCss).not.toContain('server-entry-shared-css');
          expect(page1NestedCss).not.toContain('page-two-css');
          expect(page1NestedCss).not.toContain('page-two-child-css');

          const page2CssFile = findCssAsset(compilation, 'page-two-css');
          const page2Css = readAsset(compilation, page2CssFile);
          expect(page2CssFile).not.toBe(rootCssFile);
          expect(page2CssFile).not.toBe(serverEntrySharedCssFile);
          expect(page2CssFile).not.toBe(page1CssFile);
          expect(page2CssFile).not.toBe(page1NestedCssFile);
          expect(entryCssFiles).not.toContain(page2CssFile);
          expect(page2Css).toContain('page-two-css');
          expect(page2Css).toContain('page-two-child-css');
          expect(page2Css).not.toContain('server-entry-shared-css');
          expect(page2Css).not.toContain('shared-server-css');
          expect(page2Css).not.toContain('shared-nested-server-css');
          expect(page2Css).not.toContain('page-one-nested-css');
          expect(page2Css).not.toContain('page-one-css');
          expect(page2Css).not.toContain('page-one-child-css');
        });
      }),
    ],
    optimization: {
      moduleIds: 'named',
      chunkIds: 'named',
    },
  },
]);
