import { defineConfig, definePlugin } from '@rspack/cli';
import { type Compilation, experiments } from '@rspack/core';
import path from 'node:path';

const { createPlugins, Layers } = experiments.rsc;
const { ServerPlugin, ClientPlugin } = createPlugins();

const ssrEntry = path.join(import.meta.dirname, 'src/framework/entry.ssr.js');
const rscEntry = path.join(import.meta.dirname, 'src/framework/entry.rsc.js');

const pageOnePath = path.join(import.meta.dirname, 'src/pages/PageOne.js');
const pageTwoPath = path.join(import.meta.dirname, 'src/pages/PageTwo.js');
const clientPaths = {
  pageOneA: path.join(import.meta.dirname, 'src/clients/PageOneClientA.js'),
  pageOneB: path.join(import.meta.dirname, 'src/clients/PageOneClientB.js'),
  pageOneDynamic: path.join(
    import.meta.dirname,
    'src/clients/PageOneDynamicClient.js',
  ),
  pageTwo: path.join(import.meta.dirname, 'src/clients/PageTwoClient.js'),
  eagerRoot: path.join(import.meta.dirname, 'src/clients/EagerRoot.js'),
  rootA: path.join(import.meta.dirname, 'src/clients/RootOnlyA.js'),
  rootB: path.join(import.meta.dirname, 'src/clients/RootOnlyB.js'),
  sharedAcrossPages: path.join(
    import.meta.dirname,
    'src/clients/SharedAcrossPages.js',
  ),
  sharedRootAndPage: path.join(
    import.meta.dirname,
    'src/clients/SharedRootAndPage.js',
  ),
  sharedServerChild: path.join(
    import.meta.dirname,
    'src/clients/SharedServerChildClient.js',
  ),
};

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

function expectSameChunks(a: { chunks: string[] }, b: { chunks: string[] }) {
  expect(a.chunks).toEqual(b.chunks);
}

function expectDifferentChunks(
  a: { chunks: string[] },
  b: { chunks: string[] },
) {
  expect(a.chunks).not.toEqual(b.chunks);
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

          const getClient = (request: string) => {
            const client = mainEntry.clientManifest[request];
            expect(client).toBeDefined();
            return client;
          };

          const pageOneA = getClient(clientPaths.pageOneA);
          const pageOneB = getClient(clientPaths.pageOneB);
          const pageOneDynamic = getClient(clientPaths.pageOneDynamic);
          const pageTwo = getClient(clientPaths.pageTwo);
          const rootA = getClient(clientPaths.rootA);
          const rootB = getClient(clientPaths.rootB);
          const sharedAcrossPages = getClient(clientPaths.sharedAcrossPages);
          const sharedRootAndPage = getClient(clientPaths.sharedRootAndPage);
          const sharedServerChild = getClient(clientPaths.sharedServerChild);

          // Both references share a JS chunk but belong to different route blocks.
          expect(pageOneA.chunks).toContain('page-clients');
          expect(pageTwo.chunks).toContain('page-clients');
          expect(pageOneA.cssFiles).toEqual(
            mainEntry.entryCssFiles[pageOnePath],
          );
          expect(pageTwo.cssFiles).toEqual(
            mainEntry.entryCssFiles[pageTwoPath],
          );

          expectSameChunks(pageOneA, pageOneB);
          expectDifferentChunks(pageOneA, pageOneDynamic);
          expectDifferentChunks(pageOneA, sharedServerChild);
          expectDifferentChunks(pageOneA, pageTwo);

          const eagerRoot = getClient(clientPaths.eagerRoot);
          expect(eagerRoot.cssFiles).toEqual(['/main.css']);
          expect(eagerRoot.chunks).toEqual([]);
          // RootOnlyA shares the initial JS chunk with EagerRoot, but still
          // needs the async chunk containing RootOnlyB and the root styles.
          expect(mainEntry.entryJsFiles).toContain('/root-clients.js');
          expect(rootA.chunks).toContain('root-clients');
          expect(rootA.chunks).toHaveLength(4);
          expect(rootA.cssFiles).toEqual(rootB.cssFiles);
          expect(rootA.cssFiles).not.toContain('/main.css');
          expectSameChunks(rootA, rootB);
          expectDifferentChunks(rootA, pageOneA);

          expectDifferentChunks(sharedAcrossPages, pageOneA);
          expectDifferentChunks(sharedAcrossPages, pageTwo);
          expectDifferentChunks(sharedRootAndPage, rootA);
          expectDifferentChunks(sharedRootAndPage, pageOneA);

          expect(
            Object.keys(mainEntry.clientManifest).filter(
              (request) => request === clientPaths.sharedAcrossPages,
            ),
          ).toHaveLength(1);
          expect(
            Object.keys(mainEntry.clientManifest).filter(
              (request) => request === clientPaths.sharedRootAndPage,
            ),
          ).toHaveLength(1);

          // SplitChunks extracts the shared stylesheet before each page's own CSS.
          expect(pageOneA.cssFiles).toHaveLength(2);
          expect(pageTwo.cssFiles).toHaveLength(2);
          expect(pageOneA.cssFiles?.[0]).toBe(pageTwo.cssFiles?.[0]);
          expect(pageOneA.cssFiles?.[1]).not.toBe(pageTwo.cssFiles?.[1]);
          expect(pageOneB.cssFiles).toBeDefined();
          expect(pageOneDynamic.cssFiles).toBeDefined();
          expect(sharedServerChild.cssFiles).toBeDefined();
          expect(mainEntry.entryCssFiles[pageOnePath]).toBeDefined();
          expect(mainEntry.entryCssFiles[pageTwoPath]).toBeDefined();

          expect(mainEntry.entryCssFiles[pageOnePath]).toEqual(
            pageOneB.cssFiles,
          );
          expect(mainEntry.entryCssFiles[pageOnePath]).not.toEqual(
            pageOneDynamic.cssFiles,
          );
          expect(mainEntry.entryCssFiles[pageOnePath]).not.toEqual(
            sharedServerChild.cssFiles,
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
    output: {
      filename: '[name].js',
      cssFilename: '[name].css',
    },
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
    plugins: [
      new ClientPlugin(),
      definePlugin((compiler) => {
        compiler.hooks.done.tap('AssertRscClientChunkGrouping', (stats) => {
          const { compilation } = stats;

          const pageOneCssFile = findCssAsset(
            compilation,
            'page-one-server-css',
          );
          const pageOneCss = readAsset(compilation, pageOneCssFile);
          expect(pageOneCss).toContain('page-one-client-a-css');
          expect(pageOneCss).toContain('page-one-client-b-css');
          expect(pageOneCss).not.toContain('page-one-dynamic-client-css');
          expect(pageOneCss).not.toContain('shared-server-child-client-css');
          expect(pageOneCss).not.toContain('page-two-client-css');
          expect(pageOneCss).not.toContain('shared-across-pages-client-css');

          const pageOneDynamicCssFile = findCssAsset(
            compilation,
            'page-one-dynamic-client-css',
          );
          expect(pageOneDynamicCssFile).not.toBe(pageOneCssFile);

          const sharedServerChildCssFile = findCssAsset(
            compilation,
            'shared-server-child-client-css',
          );
          expect(sharedServerChildCssFile).not.toBe(pageOneCssFile);

          const pageTwoCssFile = findCssAsset(
            compilation,
            'page-two-server-css',
          );
          const pageTwoCss = readAsset(compilation, pageTwoCssFile);
          expect(pageTwoCssFile).not.toBe(pageOneCssFile);
          expect(pageTwoCss).toContain('page-two-client-css');
          expect(pageTwoCss).not.toContain('page-one-client-a-css');
          expect(pageTwoCss).not.toContain('shared-across-pages-client-css');

          expect(findCssAsset(compilation, 'eager-root-css')).toBe('main.css');
          const rootCssFile = findCssAsset(compilation, 'root-client-a-css');
          const rootCss = readAsset(compilation, rootCssFile);
          expect(rootCssFile).not.toBe(pageOneCssFile);
          expect(rootCssFile).not.toBe(pageTwoCssFile);
          expect(rootCss).toContain('root-client-b-css');
          expect(rootCss).not.toContain('page-one-server-css');

          const sharedAcrossPagesCssFile = findCssAsset(
            compilation,
            'shared-across-pages-client-css',
          );
          expect(sharedAcrossPagesCssFile).not.toBe(pageOneCssFile);
          expect(sharedAcrossPagesCssFile).not.toBe(pageTwoCssFile);

          const sharedRootAndPageCssFile = findCssAsset(
            compilation,
            'shared-root-page-client-css',
          );
          expect(sharedRootAndPageCssFile).not.toBe(rootCssFile);
          expect(sharedRootAndPageCssFile).not.toBe(pageOneCssFile);
        });
      }),
    ],
    optimization: {
      moduleIds: 'named',
      chunkIds: 'named',
      splitChunks: {
        cacheGroups: {
          rootClients: {
            test: /[\\/](?:EagerRoot|RootOnlyA)\.js$/,
            chunks: 'all',
            name: 'root-clients',
            enforce: true,
          },
          pageClients: {
            test: /[\\/]Page(?:OneClientA|TwoClient)\.js$/,
            name: 'page-clients',
            enforce: true,
          },
        },
      },
    },
  },
]);
