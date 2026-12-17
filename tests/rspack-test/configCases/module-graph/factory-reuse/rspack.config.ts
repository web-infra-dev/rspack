import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const name = 'FactoryReuse';

export default defineConfig({
  resolve: {
    alias: {
      shared: path.join(import.meta.dirname, 'value.js'),
      rewrite: path.join(import.meta.dirname, 'value.js') + '?rewrite',
    },
  },
  module: {
    rules: [
      {
        test: /value\.js$/,
        // Only 'shared' reaches the issuer condition. 'rewrite' can reuse
        // resolution while afterResolve still runs for all three issuers.
        resourceQuery: /^$/,
        issuer: /child\.js$/,
        type: 'asset/source',
      },
    ],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap(
          name,
          (compilation, { normalModuleFactory }) => {
            const issuers: string[] = [];
            let created = 0;
            normalModuleFactory.hooks.afterResolve.tap(name, (data) => {
              if (data.request !== 'rewrite') return;
              const issuer = path.basename(data.contextInfo.issuer);
              issuers.push(issuer);
              if (issuer === 'child.js') {
                const create = data.createData!;
                create.resource = create.resource.replace(
                  'value.js',
                  'other.js',
                );
                create.request = create.request.replace('value.js', 'other.js');
              }
            });
            normalModuleFactory.hooks.createModule.tap(name, (data) => {
              if (data.rawRequest === 'rewrite') created++;
            });
            compilation.hooks.finishModules.tap(name, () => {
              expect(created).toBe(3);
              expect(issuers.sort()).toEqual([
                'child.js',
                'index.js',
                'leaf.js',
              ]);
            });
          },
        );
      },
    }),
  ],
});
