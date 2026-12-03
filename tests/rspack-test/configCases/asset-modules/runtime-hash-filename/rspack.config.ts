import { defineConfig } from '@rspack/cli';
import { rspack, type PathData, type RspackOptions } from '@rspack/core';

function countHashCalls(formatPath: (calls: number) => string) {
  let calls = 0;
  return ({ filename, contentHash }: PathData) => {
    if (filename && !contentHash) {
      calls += 1;
    }
    return formatPath(calls);
  };
}

export default defineConfig(
  [false, true].map((concatenateModules): RspackOptions => ({
    mode: 'development',
    output: {
      publicPath: '',
      assetModuleFilename: countHashCalls((calls) => `output-${calls}.svg`),
    },
    optimization: {
      concatenateModules,
      usedExports: true,
      splitChunks: false,
    },
    plugins: [
      new rspack.DefinePlugin({
        // Concatenation hashes the standalone asset and the asset in the group.
        EXPECTED_HASH_CALLS: concatenateModules ? 4 : 2,
      }),
    ],
    module: {
      rules: [
        {
          test: /\.svg$/,
          type: 'asset/resource',
          oneOf: [
            {
              resourceQuery: /filename/,
              generator: {
                filename: countHashCalls((calls) => `rule-${calls}.svg`),
              },
            },
            {
              resourceQuery: /public-path/,
              generator: {
                filename: 'asset.svg',
                publicPath: countHashCalls((calls) => `/public-${calls}/`),
              },
            },
          ],
        },
      ],
    },
  })),
);
