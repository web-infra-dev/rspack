import fs from 'node:fs';
import path from 'node:path';
import { CssExtractRspackPlugin, rspack } from '@rspack/core';
import { closeCompiler, runCompiler } from '@rspack/test-tools/helper/lifecycle';

function readCounts(counterFile) {
  return fs
    .readFileSync(counterFile, 'utf8')
    .trim()
    .split('\n')
    .reduce((acc, tag) => {
      acc[tag] = (acc[tag] ?? 0) + 1;
      return acc;
    }, {});
}

/** @type {import('@rspack/test-tools').TConfigCaseConfig} */
export default {
  isolateSource: true,
  findBundle(index) {
    if (index === 1) return ['./server.js'];
    if (index === 3) return ['./invalidate.js'];
    return [];
  },
  async validate(stats, _stderr, options) {
    const [clientStats, serverStats, extractReuseStats, invalidateStats] =
      stats.stats;
    const outputDir = options[0].output.path;
    const counterFile = path.join(
      path.dirname(options[0].cache.storage.directory),
      'counts.txt',
    );

    expect(
      clientStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'client|LoaderRunner'
      ],
    ).toEqual({ hits: 0, misses: 12, reused: 0, stores: 12 });
    expect(
      serverStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'server|LoaderRunner'
      ],
    ).toEqual({ hits: 7, misses: 0, reused: 7, stores: 0 });
    expect(
      extractReuseStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'extract-reuse|LoaderRunner'
      ],
    ).toEqual({ hits: 3, misses: 0, reused: 3, stores: 0 });
    expect(
      invalidateStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'invalidate|LoaderRunner'
      ],
    ).toEqual({ hits: 3, misses: 2, reused: 3, stores: 2 });

    const expectedCounts = {
      query: 2,
      inline: 1,
      alias: 2,
      mode: 2,
      'non-serializable': 2,
      css: 2,
      'css-filter': 1,
    };
    expect(readCounts(counterFile)).toEqual(expectedCounts);

    const clientCss = fs.readFileSync(path.join(outputDir, 'main.css'), 'utf8');
    expect(clientCss).toContain('coral');
    expect(clientCss).toContain('crimson');
    expect(clientCss).toContain('COLOR_SKIP');
    expect(clientCss).toContain('#234567');
    expect(clientCss).toContain('#123456');
    expect(clientCss).toContain('app-module__btn');
    expect(clientCss).toContain('app-module__card');

    const extractReuseCss = fs.readFileSync(
      path.join(options[2].output.path, 'extract-reuse.css'),
      'utf8',
    );
    expect(extractReuseCss).toContain('crimson');
    expect(extractReuseCss).toContain('COLOR_SKIP');

    const clientJs = fs.readFileSync(path.join(outputDir, 'client.js'), 'utf8');
    expect(clientJs).toContain('app-module__btn');
    expect(clientJs).toContain('app-module__card');

    const serverJs = fs.readFileSync(
      path.join(options[1].output.path, 'server.js'),
      'utf8',
    );
    expect(serverJs).toContain('app-module__btn');
    expect(serverJs).toContain('app-module__card');
    expect(serverJs).not.toContain('coral');
    expect(serverJs).not.toContain('#234567');
    expect(serverJs).not.toContain('#123456');
    expect(serverJs).not.toContain('___CSS_LOADER_EXPORT___');

    const varsLess = fs.realpathSync(path.join(options[0].context, 'vars.less'));
    expect(serverStats.compilation.fileDependencies.has(varsLess)).toBe(true);

    // Editing an @imported .less dependency in the isolated copy should
    // invalidate only the Less loader entry and refresh the shared cache.
    const originalVarsLess = fs.readFileSync(varsLess, 'utf8');
    const originalVarsStat = fs.statSync(varsLess);
    try {
      const updatedVarsTime = new Date(originalVarsStat.mtimeMs - 5_000);
      fs.writeFileSync(varsLess, '@brand: #654321;\n');
      fs.utimesSync(varsLess, updatedVarsTime, updatedVarsTime);

      const { dependencies: _serverDependencies, ...serverBaseOptions } =
        options[1];
      const invalidatedServer = rspack({
        ...serverBaseOptions,
        name: 'server-invalidated',
        entry: './styles-entry.js',
        output: {
          ...serverBaseOptions.output,
          filename: 'server-invalidated.js',
        },
      });
      try {
        const invalidatedStats = await runCompiler(invalidatedServer);
        expect(invalidatedStats.hasErrors()).toBe(false);
        expect(
          invalidatedStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
            'server-invalidated|LoaderRunner'
          ],
        ).toEqual({ hits: 2, misses: 0, reused: 1, stores: 1 });
        expect(readCounts(counterFile)).toEqual(expectedCounts);
      } finally {
        await closeCompiler(invalidatedServer);
      }

      // A fresh client compiler should reuse the updated Less output written by server.
      const clientReopen = rspack({
        ...options[0],
        name: 'client-reopen',
        entry: './styles-entry.js',
        output: {
          ...options[0].output,
          filename: 'client-reopen.js',
        },
        plugins: (options[0].plugins ?? []).map((plugin) =>
          plugin instanceof CssExtractRspackPlugin
            ? new CssExtractRspackPlugin({ filename: 'main-reopen.css' })
            : plugin,
        ),
      });
      try {
        const clientReopenStats = await runCompiler(clientReopen);
        expect(clientReopenStats.hasErrors()).toBe(false);
        expect(
          clientReopenStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
            'client-reopen|LoaderRunner'
          ],
        ).toEqual({ hits: 4, misses: 0, reused: 4, stores: 0 });
        expect(readCounts(counterFile)).toEqual(expectedCounts);

        const updatedClientCss = fs.readFileSync(
          path.join(outputDir, 'main-reopen.css'),
          'utf8',
        );
        expect(updatedClientCss).toContain('#654321');
        expect(updatedClientCss).not.toContain('#123456');
        expect(updatedClientCss).toContain('#234567');
        expect(updatedClientCss).toContain('coral');
        expect(updatedClientCss).toContain('app-module__btn');
        expect(updatedClientCss).toContain('app-module__card');
      } finally {
        await closeCompiler(clientReopen);
      }
    } finally {
      fs.writeFileSync(varsLess, originalVarsLess);
      fs.utimesSync(varsLess, originalVarsStat.atime, originalVarsStat.mtime);
    }
  },
};
