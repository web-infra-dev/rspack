import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  plugins: [
    new rspack.HtmlRspackPlugin({
      templateContent: String.raw`<!DOCTYPE html><html><body>
        <div><%= env %></div>
        <p><%="中"\é\"%></p>
        <p><%="中中"+é\"%></p>
        <p><%="😀"'\é\"%></p>
        <p><%='😀'"\é\'%></p>
        <p><%="A"+é%></p>
        <p><%="中中"+"\\test"%></p>
        <p><%="中中"+'\\test'+"!"%></p>
        <p><%= "x\\"y" %></p>
        <p><%= 'x\\'y' %></p>
        <p><%="C:\\café\\"%></p>
        <p><%="C:\\café\"%></p>
        <p><%='x\'café\'%></p>
      </body></html>`,
      templateParameters: {
        env: 'production',
        é: 'B',
      },
    }),
  ],
});
