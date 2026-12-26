import {
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  statSync,
  symlinkSync,
  unlinkSync,
} from 'node:fs';
import { join } from 'node:path';
import { rspack } from '@rspack/core';
import {
  closeCompiler,
  runCompiler,
} from '@rspack/test-tools/helper/lifecycle';
import { runNodeCase } from '@rspack/test-tools/helper/node-case';
import buildOnce from './build.mjs';

function options(context, cache = {}) {
  return {
    context: context.getSource(),
    mode: 'development',
    incremental: false,
    infrastructureLogging: { level: 'none' },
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
const contention = {
  name: 'contention',
  description: 'should protect the persistent cache across processes until close',
  options,
  async build(context, owner) {
    const buildInChildProcess = (cache, rebuild = false) =>
      runNodeCase(new URL('./build.mjs', import.meta.url), [
        options(context, cache),
        rebuild,
      ]);
    const expectedContention = {
      warnings: [expect.stringContaining('cache database is already in use')],
      reused: 0,
    };
    try {
      expect((await runCompiler(owner)).hasErrors()).toBe(false);
      // A different version would reset the owner's database if opened.
      // With incremental builds disabled, only the memory cache can supply
      // the second build's code generation result while the lock is held.
      expect(await buildInChildProcess({ version: 'other' }, true)).toEqual({
        ...expectedContention,
        reusedCode: 1,
      });
      expect(await buildInChildProcess({ name: 'independent' })).toEqual({
        warnings: [],
        reused: 0,
      });
    } finally {
      await context.closeCompiler();
    }

    const reader = rspack(options(context, { readonly: true }));
    try {
      expect((await runCompiler(reader)).hasErrors()).toBe(false);
      expect(await buildInChildProcess({ readonly: true })).toEqual({
        warnings: [],
        reused: 1,
      });
      expect(await buildInChildProcess()).toEqual(expectedContention);
    } finally {
      await closeCompiler(reader);
    }
    expect(await buildInChildProcess()).toEqual({ warnings: [], reused: 1 });

    // A pre-warmed cache copied without its lock must not be opened unguarded.
    const copy = context.getDist('cache/copy');
    cpSync(context.getDist('cache/development'), copy, { recursive: true });
    expect(await buildInChildProcess({ name: 'copy', readonly: true })).toEqual({
      warnings: [expect.stringContaining('Failed to lock cache database')],
      reused: 0,
    });
    expect(existsSync(context.getDist('cache/_locks/copy'))).toBe(false);
    expect(await buildInChildProcess({ name: 'copy' })).toEqual({
      warnings: [],
      reused: 1,
    });
  },
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const lockNames = {
  name: 'lock-names',
  description: 'should keep cache names ending in .lock usable in either order',
  options,
  async build(context) {
    for (const reused of [0, 1]) {
      for (const name of ['client', 'client.lock', 'server.lock', 'server']) {
        expect(await buildOnce(options(context, { name }))).toEqual({
          warnings: [],
          reused,
        });
      }
    }
  },
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const readonlyLoader = {
  name: 'readonly-loader',
  description:
    'should reuse a read-only compiler cache without creating a loader lock',
  options,
  async build(context, owner) {
    expect((await runCompiler(owner)).hasErrors()).toBe(false);
    await context.closeCompiler();

    const directory = context.getDist('cache');
    const snapshot = () =>
      readdirSync(directory, { recursive: true })
        .sort()
        .map((name) => {
          const path = join(directory, name);
          return [name, statSync(path).isDirectory() ? null : readFileSync(path)];
        });
    const checkReadonly = async () => {
      const before = snapshot();
      const result = await buildOnce(options(context, { readonly: true }));
      expect(snapshot()).toEqual(before);
      expect(result).toEqual({ warnings: [], reused: 1 });
    };
    await checkReadonly();
    // A pre-warmed cache may omit the optional loader lock.
    unlinkSync(context.getDist('cache/_locks/loader'));
    await checkReadonly();
  },
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const loaderLockError = {
  name: 'loader-lock-error',
  description: 'should warn once on a loader lock I/O error across rebuilds',
  options,
  async build(context, owner) {
    expect((await runCompiler(owner)).hasErrors()).toBe(false);
    await context.closeCompiler();

    // A directory cannot be opened as a writable lock file.
    const lock = context.getDist('cache/_locks/loader');
    unlinkSync(lock);
    mkdirSync(lock);
    const result = await buildOnce(options(context), true);
    expect(result.warnings).toEqual([
      expect.stringContaining('Failed to lock cache database'),
    ]);
    expect(result.reused).toBe(1);
  },
};

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
const symlink = {
  name: 'symlink',
  description: 'should lock and reset the target without replacing the link',
  options,
  async build(context, owner) {
    const target = context.getDist('cache/development');
    const link = context.getDist('cache/alias');
    const next = options(context, { name: 'alias', version: 'next' });
    try {
      expect((await runCompiler(owner)).hasErrors()).toBe(false);
      symlinkSync(target, link, 'junction');
      expect(await buildOnce(next)).toEqual({
        warnings: [expect.stringContaining('cache database is already in use')],
        reused: 0,
      });
    } finally {
      await context.closeCompiler();
    }
    expect(await buildOnce(next)).toEqual({ warnings: [], reused: 0 });
    expect(realpathSync(link)).toBe(realpathSync(target));
    expect(await buildOnce(options(context, { version: 'next' }))).toEqual({
      warnings: [],
      reused: 1,
    });
  },
};

export default [contention, lockNames, readonlyLoader, loaderLockError, symlink];
