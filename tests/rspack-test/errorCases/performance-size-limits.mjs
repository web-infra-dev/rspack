import path from 'node:path';

let filtered;

export default [
  {
    description:
      'should filter each asset once and list oversized assets in order',
    options() {
      filtered = [];
      return {
        entry: {
          main: './entry-point.js',
          zeta: './entry-point.js',
          alpha: './entry-point.js',
        },
        performance: {
          hints: 'warning',
          maxAssetSize: 1152,
          maxEntrypointSize: 1152,
          assetFilter(name) {
            filtered.push(name);
            return true;
          },
        },
        plugins: [
          {
            apply(compiler) {
              const { RawSource } = compiler.webpack.sources;
              compiler.hooks.thisCompilation.tap('Test', (compilation) => {
                compilation.hooks.processAssets.tap('Test', () => {
                  for (const { name } of compilation.getAssets()) {
                    compilation.updateAsset(name, new RawSource('x'.repeat(3854)));
                  }
                });
              });
            },
          },
        ],
      };
    },
    check({ errors, warnings }) {
      expect(errors).toHaveLength(0);
      expect(filtered.sort()).toEqual(['alpha.js', 'main.js', 'zeta.js']);
      const [assets, entrypoints] = warnings.map(({ message }) => message);
      expect(assets).toContain('recommended size limit (1.13 KiB)');
      expect(assets.match(/\w+\.js \([^)]+\)/g)).toEqual([
        'alpha.js (3.76 KiB)',
        'main.js (3.76 KiB)',
        'zeta.js (3.76 KiB)',
      ]);
      expect(entrypoints).toContain('main (3.76 KiB)');
    },
  },
  {
    description: 'should count a file shared by chunks once per entrypoint',
    options() {
      return {
        mode: 'production',
        context: path.join(import.meta.dirname, 'performance-size-limits'),
        entry: './index.js',
        output: { cssFilename: 'shared.css' },
        optimization: {
          concatenateModules: false,
          splitChunks: {
            cacheGroups: {
              b: { test: /b\.css$/, name: 'b', chunks: 'all', enforce: true },
            },
          },
        },
        performance: {
          hints: 'warning',
          maxEntrypointSize: 1,
          assetFilter: (name) => name.endsWith('.css'),
        },
      };
    },
    check({ errors, warnings }) {
      expect(errors).toHaveLength(0);
      expect(warnings[0].message).toContain('entrypoint size limit');
      expect(warnings[0].message.match(/shared\.css/g)).toHaveLength(1);
    },
  },
];
