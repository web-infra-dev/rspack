import { DefinePlugin } from '@rspack/core';

export default (['text', 'css-style-sheet'] as const).flatMap((exportType) =>
  [false, true].map((concatenateModules) => ({
    target: 'web',
    mode: 'development',
    devtool: false,
    optimization: {
      concatenateModules,
      minimize: false,
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/module',
          parser: { exportType },
          generator: { localIdentName: '[local]' },
        },
        {
          test: /\.svg$/,
          type: 'asset/resource',
          generator: { filename: 'assets/[name][ext]' },
        },
      ],
    },
    plugins: [
      new DefinePlugin({
        EXPORT_TYPE: JSON.stringify(exportType),
      }),
    ],
  })),
);
