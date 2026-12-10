import {
  rspack,
  type Compiler,
  type DevTool,
  type RspackOptions,
} from '@rspack/core';

const devtools = [
  'source-map',
  'index-source-map',
  'index-source-map-debugids',
  'hidden-nosources-index-source-map',
  'nosources-index-source-map',
] satisfies DevTool[];

export default devtools.map((devtool, index): RspackOptions => ({
  mode: 'development',
  target: 'node',
  devtool:
    devtool === 'nosources-index-source-map'
      ? [{ type: 'javascript', use: devtool }]
      : devtool,
  node: { __dirname: false },
  externals: { 'source-map': 'commonjs source-map' },
  plugins: [
    new rspack.DefinePlugin({
      BUNDLE_FILENAME: JSON.stringify(`bundle${index}.js`),
      EXPECT_INDEXED_MAP: JSON.stringify(devtool.includes('index-source-map')),
      EXPECT_HIDDEN_MAP: JSON.stringify(devtool.startsWith('hidden-')),
      EXPECT_NO_SOURCES: JSON.stringify(devtool.includes('nosources')),
      EXPECT_DEBUG_ID: JSON.stringify(devtool.endsWith('-debugids')),
    }),
    {
      apply(compiler: Compiler) {
        const { CachedSource, ConcatSource, OriginalSource, SourceMapSource } =
          compiler.rspack.sources;
        compiler.hooks.thisCompilation.tap(
          'SingleSectionMap',
          (compilation) => {
            compilation.hooks.processAssets.tap(
              {
                name: 'SingleSectionMap',
                stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
              },
              () => {
                const mapped = new OriginalSource(
                  'globalThis.singleSection = 1;\n',
                  'single-section.js',
                );
                const unmapped = new SourceMapSource('\n', 'unmapped.js', {
                  version: 3,
                  file: 'unmapped.js',
                  sources: [],
                  names: [],
                  mappings: '',
                });
                const leafText = 'globalThis.leaf = 1;\n';
                compilation.emitAsset(
                  `bundle${index}.leaf.js`,
                  new SourceMapSource(
                    leafText,
                    'leaf.js',
                    JSON.stringify({
                      version: 3,
                      file: 'original-output.js',
                      sources: ['leaf-input.js'],
                      sourcesContent: [leafText],
                      names: [],
                      mappings: 'AAAA',
                      sourceRoot: 'original/',
                      debugId: '01234567-89ab-cdef-0123-456789abcdef',
                      ignoreList: [0],
                    }),
                  ),
                );
                compilation.emitAsset(
                  `bundle${index}.origin.js`,
                  new ConcatSource(mapped, unmapped),
                );
                compilation.emitAsset(
                  `bundle${index}.offset.js`,
                  new ConcatSource("\n'🚀'; ", mapped, unmapped),
                );
                const nested = new ConcatSource(
                  new OriginalSource('let nestedA = 1; ', 'nested-a.js'),
                  new OriginalSource('let nestedB = 2;\n', 'nested-b.js'),
                );
                for (const [kind, child] of [
                  ['nested', nested],
                  ['cached-nested', new CachedSource(new CachedSource(nested))],
                ] as const) {
                  compilation.emitAsset(
                    `bundle${index}.${kind}.js`,
                    new ConcatSource(
                      "'🚀'; ",
                      child,
                      new OriginalSource('let nestedC = 3;', 'nested-c.js'),
                    ),
                  );
                }

                const cached = new CachedSource(
                  new ConcatSource(
                    new OriginalSource('let cachedOnly = 1;', 'cached-only.js'),
                  ),
                );
                cached.source();
                cached.map({ columns: true });
                compilation.emitAsset(
                  `bundle${index}.restored-cache.js`,
                  new CachedSource(nested, cached.getCachedData()),
                );
              },
            );
          },
        );
      },
    },
  ],
}));
