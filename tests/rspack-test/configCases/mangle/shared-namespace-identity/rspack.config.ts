import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true, 'modern-module'].map((mode, index) => {
    const modernModule = mode === 'modern-module';
    const extension = modernModule ? 'mjs' : 'js';
    return {
      mode: 'production',
      target: 'node',
      entry: {
        main: { import: './index.js', filename: `bundle${index}.${extension}` },
      },
      output: {
        chunkFilename: `${index}-[name].${extension}`,
        library: modernModule ? { type: 'modern-module' } : undefined,
      },
      optimization: {
        minimize: false,
        mangleExports: 'size',
        concatenateModules: mode !== false,
        splitChunks: {
          cacheGroups: {
            shared: {
              test: /[\\/]shared[\\/]/,
              name: 'shared',
              chunks: 'async',
              minChunks: 2,
              enforce: true,
            },
          },
        },
      },
    };
  }),
);
