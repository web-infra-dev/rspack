import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const fragment = `<div style="margin: 0px 0px 0px 0px;"></div>
  <div style="color: red; invalid"></div>`;

export default defineConfig({
  plugins: [
    new rspack.HtmlRspackPlugin({
      template: './index.html',
      minify: true,
    }),
    new rspack.HtmlRspackPlugin({
      filename: 'fragment.html',
      templateContent: fragment,
      inject: false,
    }),
    new rspack.HtmlRspackPlugin({
      filename: 'unminified.html',
      templateContent: fragment,
      inject: false,
      minify: false,
    }),
  ],
});
