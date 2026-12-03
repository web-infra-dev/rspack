import { defineConfig, definePlugin } from '@rspack/cli';
import { type Configuration, rspack } from '@rspack/core';

const EXPECTED_NON_CONFLICT_ORDER = ['.nc-z', '.nc-a'];
const EXPECTED_CONFLICT_ORDER = ['.cf-x', '.cf-a', '.cf-y'];

function extractClasses(css: string): string[] {
  return css.match(/\.(nc-[za]|cf-[axy])\b/g) ?? [];
}

function createSplitChunks(
  isExtract: boolean,
): NonNullable<Configuration['optimization']>['splitChunks'] {
  const typeOption = isExtract ? { type: 'css/mini-extract' } : {};
  return {
    cacheGroups: {
      default: false,
      defaultVendors: false,
      nonConflict: {
        chunks: 'async',
        enforce: true,
        name: 'non-conflict',
        test: /nc-[za]\.css$/,
        ...typeOption,
      },
      conflict: {
        chunks: 'async',
        enforce: true,
        name: 'conflict',
        test: /cf-[axy]\.css$/,
        ...typeOption,
      },
    },
  };
}

export default defineConfig([
  {
    name: 'extract',
    target: 'web',
    mode: 'development',
    output: {
      filename: 'extract/[name].js',
      chunkFilename: 'extract/[name].js',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'javascript/auto',
          use: [rspack.CssExtractRspackPlugin.loader, 'css-loader'],
        },
      ],
    },
    optimization: {
      splitChunks: createSplitChunks(true),
    },
    plugins: [
      new rspack.CssExtractRspackPlugin({
        filename: 'extract/[name].css',
        chunkFilename: 'extract/[name].css',
        ignoreOrder: true,
      }),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('ASSERT_EXTRACT', (stats) => {
            expect(stats.compilation.warnings).toHaveLength(0);
            const nonConflictCss = stats.compilation
              .getAsset('extract/non-conflict.css')
              ?.source.source()
              .toString();
            const conflictCss = stats.compilation
              .getAsset('extract/conflict.css')
              ?.source.source()
              .toString();
            expect(nonConflictCss).toBeDefined();
            expect(conflictCss).toBeDefined();
            expect(
              stats.compilation.getAsset('extract/non-conflict.js'),
            ).toBeUndefined();
            expect(
              stats.compilation.getAsset('extract/conflict.js'),
            ).toBeUndefined();

            expect(extractClasses(nonConflictCss!)).toEqual(
              EXPECTED_NON_CONFLICT_ORDER,
            );
            expect(extractClasses(conflictCss!)).toEqual(
              EXPECTED_CONFLICT_ORDER,
            );
          });
        },
      }),
    ],
  },
  {
    name: 'compat-ignore',
    target: 'web',
    mode: 'development',
    output: {
      filename: 'compat-ignore/[name].js',
      chunkFilename: 'compat-ignore/[name].js',
      cssFilename: 'compat-ignore/[name].css',
      cssChunkFilename: 'compat-ignore/[name].css',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
        },
      ],
    },
    optimization: {
      splitChunks: createSplitChunks(false),
    },
    plugins: [
      new rspack.experiments.CssCompatPlugin({
        ignoreOrder: true,
      }),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('ASSERT_COMPAT_IGNORE', (stats) => {
            expect(stats.compilation.warnings).toHaveLength(0);
            const nonConflictCss = stats.compilation
              .getAsset('compat-ignore/non-conflict.css')
              ?.source.source()
              .toString();
            const conflictCss = stats.compilation
              .getAsset('compat-ignore/conflict.css')
              ?.source.source()
              .toString();
            expect(nonConflictCss).toBeDefined();
            expect(conflictCss).toBeDefined();
            expect(
              stats.compilation.getAsset('compat-ignore/non-conflict.js'),
            ).toBeUndefined();
            expect(
              stats.compilation.getAsset('compat-ignore/conflict.js'),
            ).toBeUndefined();

            expect(extractClasses(nonConflictCss!)).toEqual(
              EXPECTED_NON_CONFLICT_ORDER,
            );
            expect(extractClasses(conflictCss!)).toEqual(
              EXPECTED_CONFLICT_ORDER,
            );
          });
        },
      }),
    ],
  },
  {
    name: 'compat-warn',
    target: 'web',
    mode: 'development',
    output: {
      filename: 'compat-warn/[name].js',
      chunkFilename: 'compat-warn/[name].js',
      cssFilename: 'compat-warn/[name].css',
      cssChunkFilename: 'compat-warn/[name].css',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
        },
      ],
    },
    optimization: {
      splitChunks: createSplitChunks(false),
    },
    plugins: [
      new rspack.experiments.CssCompatPlugin({
        ignoreOrder: false,
      }),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('ASSERT_COMPAT_WARN', (stats) => {
            expect(stats.compilation.warnings).toHaveLength(2);
            expect(stats.compilation.warnings[0]?.message).toMatch(
              /chunk conflict \[CssCompatPlugin\][\s\S]*Conflicting order[\s\S]*cf-x\.css/,
            );
            expect(stats.compilation.warnings[1]?.message).toMatch(
              /chunk conflict \[CssCompatPlugin\][\s\S]*Conflicting order[\s\S]*cf-a\.css/,
            );
            const nonConflictCss = stats.compilation
              .getAsset('compat-warn/non-conflict.css')
              ?.source.source()
              .toString();
            const conflictCss = stats.compilation
              .getAsset('compat-warn/conflict.css')
              ?.source.source()
              .toString();
            expect(nonConflictCss).toBeDefined();
            expect(conflictCss).toBeDefined();
            expect(
              stats.compilation.getAsset('compat-warn/non-conflict.js'),
            ).toBeUndefined();
            expect(
              stats.compilation.getAsset('compat-warn/conflict.js'),
            ).toBeUndefined();

            expect(extractClasses(nonConflictCss!)).toEqual(
              EXPECTED_NON_CONFLICT_ORDER,
            );
            expect(extractClasses(conflictCss!)).toEqual(
              EXPECTED_CONFLICT_ORDER,
            );
          });
        },
      }),
    ],
  },
]);
