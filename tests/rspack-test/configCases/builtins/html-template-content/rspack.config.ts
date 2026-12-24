import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  plugins: [
    new rspack.HtmlRspackPlugin({
      templateContent: String.raw`<!DOCTYPE html><html><body>
        <div><%= env %></div>
        <p><%="A"+é%></p>
        <p><%="中中"+'\\test'+"!"%></p>
        <p><%= "中\"文" + '😀\'é' %></p>
        <p><%= "x\\\"y" %></p>
        <p><%="C:\\café\\"+"file"%></p>
        <p><%= '' + "a'b" + 'c"d' %></p>
        <p>percent:中<%% %> <%= 1 + 2 * 3 %>%</p>
        <p>unicode:<% for ch in "A中😀" { %><%= index %><%= ch %><% } %></p>
        <p>nested:<% for x in range(2) { %><% for y in arr { %><%= x %><%= y %><% break %><% } %><% } %></p>
        <p>condition:<% if !!(env == "production") { %><%= env %><% } %></p>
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
