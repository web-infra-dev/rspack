import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  plugins: [
    new rspack.HtmlRspackPlugin({
      templateContent: String.raw`<!DOCTYPE html><html><body>
        <div><%= env %></div>
        <p><%= "x\\"y" %></p>
        <p><%= 'x\\'y' %></p>
        <p><%="C:\\café\\"%></p>
        <p><%="C:\\café\"%></p>
        <p><%='x\'café\'%></p>
      </body></html>`,
      templateParameters: {
        env: 'production',
      },
    }),
  ],
});
