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
        <p>loop:<% for x in (arr) { %><%= x %><% } %></p>
        <p>range:<% for x in (range(3)) { %><%= x %><% } %></p>
        <p>files:<% for x in (htmlRspackPlugin.files.js) { %><%= x %>;<% } %></p>
      </body></html>`,
      templateParameters: {
        env: 'production',
        arr: 'AB',
        é: 'B',
      },
    }),
  ],
});
