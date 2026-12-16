import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack, type Compiler, type RuleSetRule } from '@rspack/core';

const { createPlugins, Layers } = rspack.experiments.rsc;
const { ServerPlugin, ClientPlugin } = createPlugins();

const appendOverrides = {
  apply(compiler: Compiler) {
    compiler.hooks.finishMake.tapPromise(
      'AppendOverrides',
      (compilation) =>
        new Promise<void>((resolve, reject) => {
          compilation.addEntry(
            compiler.context,
            rspack.EntryPlugin.createDependency('./overrides.css'),
            { name: 'main' },
            (error) => (error ? reject(error) : resolve()),
          );
        }),
    );
  },
};

const rules: RuleSetRule[] = [
  {
    test: /\.js$/,
    loader: 'builtin:swc-loader',
    options: { rspackExperiments: { reactServerComponents: true } },
  },
  { test: /\.css$/, type: 'css' },
];
export default defineConfig([
  {
    mode: 'production',
    target: 'node',
    optimization: { minimize: true },
    entry: { main: { import: './server.js', layer: Layers.rsc } },
    output: { filename: 'server/[name].js' },
    module: {
      rules: [
        ...rules,
        {
          issuerLayer: Layers.rsc,
          resolve: { conditionNames: ['react-server', '...'] },
        },
      ],
    },
    plugins: [
      definePlugin((compiler) => {
        let clientReferences: string[];
        new ServerPlugin({
          onManifest(result) {
            clientReferences = Object.keys(result.main.clientManifest)
              .map((file) => path.basename(file))
              .sort();
          },
        }).apply(compiler);
        compiler.hooks.done.tap('CheckManifest', () => {
          expect(clientReferences).toEqual(['inner.js', 'outer.js']);
        });
      }),
    ],
  },
  {
    mode: 'production',
    target: 'web',
    entry: './client.js',
    output: { filename: 'client/[name].js', cssFilename: 'client/[name].css' },
    optimization: { minimize: false },
    module: { rules },
    plugins: [
      new ClientPlugin(),
      appendOverrides,
      definePlugin((compiler) => {
        compiler.hooks.done.tap('CheckCssOrder', () => {
          const css = fs.readFileSync(
            path.join(compiler.outputPath, 'client/main.css'),
            'utf8',
          );
          expect(css).toMatch(/color:\s*red[\s\S]*color:\s*blue/);
        });
      }),
    ],
  },
]);
