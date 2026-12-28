import { defineConfig } from '@rspack/cli';

const config = (
  index: number,
  concatenateModules: boolean,
  library?: { type: 'modern-module' },
) => ({
  mode: 'production' as const,
  output: {
    module: true,
    filename: `[name]-${index}.mjs`,
    library,
  },
  optimization: {
    minimize: false,
    concatenateModules,
  },
  module: {
    parser: {
      javascript: {
        url: 'new-url-relative' as const,
      },
    },
    rules: [
      {
        test: /\.svg$/,
        resourceQuery: /inline/,
        type: 'asset/inline' as const,
      },
    ],
  },
});

export default defineConfig([
  config(0, true),
  config(1, false),
  config(2, true, { type: 'modern-module' }),
]);
