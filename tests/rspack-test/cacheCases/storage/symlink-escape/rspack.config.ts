import fs from 'node:fs';
import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import type { Compiler, PersistentCacheOptions } from '@rspack/core';

const cacheDir = path.join(import.meta.dirname, 'cache');
const outsideDir = path.join(import.meta.dirname, 'outside');
const outsideData = path.join(outsideDir, 'data');
const linkedLocation = path.join(cacheDir, 'link', 'data');

fs.mkdirSync(cacheDir, { recursive: true });
fs.mkdirSync(outsideData, { recursive: true });
fs.writeFileSync(path.join(outsideData, 'package.json'), '{"name":"keep"}');
fs.writeFileSync(path.join(outsideData, 'CURRENT'), 'corrupt');

fs.symlinkSync(outsideDir, path.join(cacheDir, 'link'), 'junction');

class SymlinkEscapeTestPlugin {
  private compilerIndex = 0;
  private currentBeforeValidation = '';

  apply(compiler: Compiler) {
    const generation = this.compilerIndex++;
    const cache = compiler.options.cache as PersistentCacheOptions;
    cache.version = generation === 2 ? 'v2' : 'v1';

    const warnings: string[] = [];
    compiler.hooks.infrastructureLog.tap(
      'SymlinkEscapeTest',
      (name, type, args) => {
        if (name === 'rspack.cache' && type === 'warn') {
          warnings.push(String(args[0]));
        }
      },
    );

    compiler.hooks.done.tap('SymlinkEscapeTest', () => {
      if (generation === 0) {
        expect(warnings).toHaveLength(1);
        expect(warnings[0]).toMatchInlineSnapshot(`
          Filesystem cache unavailable for this session: Failed to reset cache database: cache path <TEST_ROOT>/js/temp/cache/cacheCases/storage/symlink-escape/src/cache/link/data is outside storage directory <TEST_ROOT>/js/temp/cache/cacheCases/storage/symlink-escape/src/cache
            Caused by:
              - Open cache database from <TEST_ROOT>/js/temp/cache/cacheCases/storage/symlink-escape/src/cache/link/data failed
              - Loading persistence directory failed
              - CURRENT file at <TEST_ROOT>/js/temp/cache/cacheCases/storage/symlink-escape/src/cache/link/data/CURRENT is corrupt (7 bytes)
              - expected value at line 1 column 1
        `);
        expect(
          fs.readFileSync(path.join(outsideData, 'package.json'), 'utf8'),
        ).toBe('{"name":"keep"}');
        expect(fs.readFileSync(path.join(outsideData, 'CURRENT'), 'utf8')).toBe(
          'corrupt',
        );
        expect(fs.existsSync(path.join(cacheDir, '_stale'))).toBe(false);
      } else if (generation === 1) {
        expect(warnings).toEqual([]);
      } else if (generation === 2) {
        expect(warnings).toHaveLength(1);
        expect(warnings[0]).toMatchInlineSnapshot(`
          Filesystem cache unavailable for this session: cache path <TEST_ROOT>/js/temp/cache/cacheCases/storage/symlink-escape/src/cache/link/data is outside storage directory <TEST_ROOT>/js/temp/cache/cacheCases/storage/symlink-escape/src/cache
        `);
        expect(fs.readFileSync(path.join(outsideData, '.keep'), 'utf8')).toBe(
          'keep',
        );
        expect(fs.readFileSync(path.join(outsideData, 'CURRENT'), 'utf8')).toBe(
          this.currentBeforeValidation,
        );
        expect(fs.existsSync(path.join(cacheDir, '_stale'))).toBe(false);
      }
    });

    compiler.cache.hooks.shutdown.tap('SymlinkEscapeTest', () => {
      if (generation === 0) {
        fs.rmSync(path.join(outsideData, 'package.json'));
        fs.rmSync(path.join(outsideData, 'CURRENT'));
        fs.writeFileSync(path.join(outsideData, '.keep'), 'keep');
      } else if (generation === 1) {
        this.currentBeforeValidation = fs.readFileSync(
          path.join(outsideData, 'CURRENT'),
          'utf8',
        );
      }
    });
  }
}

export default defineConfig({
  mode: 'development',
  cache: {
    type: 'persistent',
    maxMemoryGenerations: 0,
    storage: {
      type: 'filesystem',
      directory: cacheDir,
      location: linkedLocation,
    },
  },
  infrastructureLogging: { level: 'none' },
  plugins: [new SymlinkEscapeTestPlugin()],
});
