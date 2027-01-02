import path from 'node:path';
import type { RsbuildPlugin } from 'rstack/app';

const entry = 'release-2-4';

// Direct visits can animate the prerendered DOM without hydrating the docs
// app. Client-side navigation and development still mount the React page.
export const release24: RsbuildPlugin = {
  name: entry,
  setup(api) {
    api.modifyBundlerChain((chain, { environment, isProd }) => {
      if (isProd && environment.name === 'web') {
        chain.entry(entry).add(path.join(import.meta.dirname, 'client.ts'));
      }
    });

    let docs: string[] = [];
    let tour: string[] = [];
    api.processAssets(
      { environments: ['web'], stage: 'optimize-transfer' },
      ({ compilation, environment }) => {
        const prefix = environment.config.output.assetPrefix;
        const scripts = (name: string) =>
          (compilation.entrypoints.get(name)?.getFiles() ?? [])
            .filter((file) => file.endsWith('.js'))
            .map(
              (file) =>
                `<script type="module" src="${prefix}${file}"></script>`,
            );
        docs = scripts('index');
        tour = scripts(entry);
      },
    );

    // Rspress emits the localized HTML in the node compilation after the
    // web assets are finalized. Keep its CSS, font, locale and head tags.
    api.processAssets(
      { environments: ['node'], stage: 'report' },
      ({ compilation, sources }) => {
        if (!docs.length || !tour.length) return;
        for (const page of ['release/2-4.html', 'zh/release/2-4.html']) {
          const html = compilation.getAsset(page)?.source.source().toString();
          if (!html?.includes(`id="${entry}"`)) continue;
          // Keep normal hydration if a template change prevents a full swap.
          if (!docs.every((tag) => html.includes(tag))) continue;
          let standalone = html.replace(
            /<link rel="modulepreload" [^>]+>/g,
            '',
          );
          for (const tag of docs) standalone = standalone.replace(tag, '');
          standalone = standalone.replace(
            '</head>',
            `${tour.join('\n')}</head>`,
          );
          compilation.updateAsset(page, new sources.RawSource(standalone));
        }
      },
    );
  },
};
