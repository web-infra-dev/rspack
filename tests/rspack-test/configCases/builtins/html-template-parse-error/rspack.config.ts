import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  plugins: [
    new rspack.HtmlRspackPlugin({
      templateContent: '<%= "unterminated %>',
    }),
    new rspack.HtmlRspackPlugin({
      filename: 'nested.html',
      templateContent: '<%= ' + '('.repeat(100) + '1' + ')'.repeat(100) + ' %>',
    }),
  ],
});
