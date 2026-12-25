import { defineConfig, definePlugin } from '@rspack/cli';
import { HtmlRspackPlugin, type HtmlRspackPluginOptions } from '@rspack/core';

const templateOptions: HtmlRspackPluginOptions = {
  minify: false,
  inject: false,
  templateParameters(params) {
    const { attributes } = params.htmlRspackPlugin.tags.headTags[0];
    expect(attributes).toMatchObject({
      defer: true,
      'data-is-initial': 'true',
      'data-empty': '',
    });
    attributes.async = false;
    attributes.nonce = null;
    return params;
  },
};

export default defineConfig({
  plugins: [
    new HtmlRspackPlugin({ filename: 'injected.html', minify: false }),
    new HtmlRspackPlugin({
      ...templateOptions,
      filename: 'function.html',
      templateContent: ({ htmlRspackPlugin }) =>
        `<head>${htmlRspackPlugin.tags.headTags}</head>`,
    }),
    new HtmlRspackPlugin({
      ...templateOptions,
      filename: 'builtin.html',
      templateContent:
        '<head><%= toHtml(htmlRspackPlugin.tags.headTags) %></head>',
    }),
    new HtmlRspackPlugin({
      filename: 'conditional.html',
      inject: false,
      minify: false,
      scriptLoading: 'defer',
      templateContent: `<head>
        <% for tag in htmlRspackPlugin.tags.headTags { %>
          <% if tag.attributes.defer { %>
            <%= toHtml(tag) %>
          <% } %>
        <% } %>
      </head>`,
    }),
    definePlugin({
      apply(compiler) {
        compiler.hooks.compilation.tap('TestPlugin', (compilation) => {
          const hooks = HtmlRspackPlugin.getCompilationHooks(compilation);
          hooks.alterAssetTags.tap('TestPlugin', (data) => {
            for (const tag of data.assetTags.scripts) {
              tag.attributes['data-is-initial'] = 'true';
              tag.attributes['data-empty'] = '';
            }
            return data;
          });
        });
      },
    }),
  ],
});
