import { DefinePlugin } from '@rspack/core';

export default (['text', 'css-style-sheet'] as const).map((exportType) => ({
  target: 'web',
  mode: 'development',
  devtool: false,
  optimization: {
    concatenateModules: false,
    minimize: false,
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css',
        parser: { exportType },
      },
    ],
  },
  plugins: [
    new DefinePlugin({
      EXPORT_TYPE: JSON.stringify(exportType),
    }),
  ],
}));
