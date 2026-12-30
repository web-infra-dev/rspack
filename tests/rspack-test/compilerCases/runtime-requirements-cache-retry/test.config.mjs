import { execFileSync } from 'node:child_process';
import path from 'node:path';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description:
    'watch should discard caches from before a failed make on a full rebuild',
  async run() {
    // Global tracing is process-wide. Isolate it from the other compiler cases.
    const trace = execFileSync(
      process.execPath,
      [path.join(import.meta.dirname, 'watch.mjs')],
      {
        encoding: 'utf8',
        timeout: 20_000,
      },
    );

    // Both native hooks run only on cache misses. The first build and the
    // retry must run them, but the next unchanged rebuild should hit both caches.
    const misses = [];
    for (const line of trace.trim().split('\n')) {
      const name = JSON.parse(line).span?.name;
      if (name === 'EsmLibraryPlugin:compilation') misses.push([]);
      if (name === 'EsmLibraryPlugin:additional_module_runtime_requirements') {
        misses.at(-1).push('runtime');
      }
      if (name === 'EsmLibraryPlugin:render_chunk_content') {
        misses.at(-1).push('render');
      }
    }
    expect(misses).toEqual([
      ['runtime', 'render'],
      [],
      ['runtime', 'render'],
      [],
    ]);
  },
};
