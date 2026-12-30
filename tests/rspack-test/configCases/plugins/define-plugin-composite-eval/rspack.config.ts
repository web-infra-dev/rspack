import { defineConfig } from '@rspack/cli';
import { DefinePlugin, HotModuleReplacementPlugin } from '@rspack/core';

export default defineConfig({
  mode: 'development',
  module: {
    rules: [
      {
        resourceQuery: /raw/,
        type: 'asset/source',
      },
    ],
    parser: {
      javascript: {
        exprContextCritical: false,
        wrappedContextCritical: false,
      },
    },
  },
  plugins: [
    new HotModuleReplacementPlugin(),
    new DefinePlugin({
      PATH: '"prefix-" + lang',
      SUB_PATH: '"./dir/" + lang',
      SUFFIX_PATH: 'lang + ".js"',
      TPL_PATH: '`./dir/${lang}`',
      STATIC_RAW_TPL: 'String.raw`./dir/en`',
      COND_PATH: 'useEn ? "./dir/en" : "./dir/fr"',
      CONST_COND_PATH: 'true ? "./dir/en" : "fail"',
      STATIC_PARTS: '["./dir/en.js"]',
      HMR_DEPS: '["./dir/en", "./dir/fr"]',
      SUB_DIR: '"sub/"',
      'typeof BAR': '"str-" + lang',
    }),
  ],
});
