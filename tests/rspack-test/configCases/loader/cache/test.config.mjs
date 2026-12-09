import fs from 'node:fs';
import path from 'node:path';

/** @type {import('@rspack/test-tools').TConfigCaseConfig} */
export default {
  findBundle(index) {
    if (index === 1) return ['./server.js'];
    if (index === 3) return ['./invalidate.js'];
    return [];
  },
  validate(stats, _stderr, options) {
    const [clientStats, serverStats, extractReuseStats, invalidateStats] =
      stats.stats;

    expect(
      clientStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'client|loader'
      ],
    ).toEqual({ hits: 0, misses: 12, reused: 0, stores: 12 });
    expect(
      serverStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'server|loader'
      ],
    ).toEqual({ hits: 7, misses: 0, reused: 7, stores: 0 });
    expect(
      extractReuseStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'extract-reuse|loader'
      ],
    ).toEqual({ hits: 3, misses: 0, reused: 3, stores: 0 });
    expect(
      invalidateStats.toJson({ all: false, cacheInfo: true }).cacheInfo?.[
        'invalidate|loader'
      ],
    ).toEqual({ hits: 3, misses: 2, reused: 3, stores: 2 });

    const counts = fs
      .readFileSync(path.join(options[0].output.path, 'counts.txt'), 'utf8')
      .trim()
      .split('\n')
      .reduce((acc, tag) => {
        acc[tag] = (acc[tag] ?? 0) + 1;
        return acc;
      }, {});
    expect(counts).toEqual({
      query: 2,
      inline: 1,
      alias: 2,
      mode: 2,
      'non-serializable': 2,
      css: 2,
      'css-filter': 1,
    });

    const clientCss = fs.readFileSync(
      path.join(options[0].output.path, 'main.css'),
      'utf8',
    );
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

    const clientJs = fs.readFileSync(
      path.join(options[0].output.path, 'client.js'),
      'utf8',
    );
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

    const varsLess = fs.realpathSync(
      path.join(import.meta.dirname, 'vars.less'),
    );
    expect(serverStats.compilation.fileDependencies.has(varsLess)).toBe(true);
  },
};
