import { cpSync, existsSync } from 'node:fs';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';
import { runNodeCase } from '@rspack/test-tools/helper/node-case';

function options(context, cache = {}) {
  return {
    context: context.getSource(),
    mode: 'development',
    incremental: false,
    entry: './index.js',
    output: { path: context.getDist('output') },
    cache: {
      type: 'persistent',
      storage: { type: 'filesystem', directory: context.getDist('cache') },
      ...cache,
    },
  };
}

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'should protect the persistent cache across processes until close',
  options,
  async build(context, owner) {
    const build = (cache, rebuild = false) =>
      runNodeCase(new URL('./build.mjs', import.meta.url), [
        options(context, cache),
        rebuild,
      ]);
    const busy = {
      warnings: [expect.stringContaining('cache database is already in use')],
      reused: 0,
    };
    try {
      expect((await runCompiler(owner)).hasErrors()).toBe(false);
      // A different version would reset the owner's database if opened.
      // With incremental builds disabled, only the memory cache can supply
      // the second build's code generation result while the lock is held.
      expect(await build({ version: 'other' }, true)).toEqual({
        ...busy,
        reusedCode: 1,
      });
      expect(await build({ name: 'independent' })).toEqual({
        warnings: [],
        reused: 0,
      });
    } finally {
      await context.closeCompiler();
    }

    const reader = rspack(options(context, { readonly: true }));
    try {
      expect((await runCompiler(reader)).hasErrors()).toBe(false);
      expect(await build({ readonly: true })).toEqual({ warnings: [], reused: 1 });
      expect(await build()).toEqual(busy);
    } finally {
      await closeCompiler(reader);
    }
    expect(await build()).toEqual({ warnings: [], reused: 1 });

    // A pre-warmed cache copied without its lock must not be opened unguarded.
    const copy = context.getDist('cache/copy');
    cpSync(context.getDist('cache/development'), copy, { recursive: true });
    expect(await build({ name: 'copy', readonly: true })).toEqual({
      warnings: [expect.stringContaining('Failed to lock cache database')],
      reused: 0,
    });
    expect(existsSync(`${copy}.lock`)).toBe(false);
    expect(await build({ name: 'copy' })).toEqual({ warnings: [], reused: 1 });
  },
};
