import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const cacheDir = path.join(import.meta.dirname, 'cache');
const cacheLocation = path.join(cacheDir, 'development');
const legacyEntry = path.join(cacheLocation, 'rspack_v_0123456789abcdef');

fs.mkdirSync(legacyEntry, { recursive: true });
fs.writeFileSync(path.join(legacyEntry, '0.pack'), 'legacy');

let compilerIndex = 0;

export default defineConfig({
  mode: 'development',
  cache: {
    type: 'persistent',
    maxMemoryGenerations: 0,
    storage: {
      type: 'filesystem',
      directory: cacheDir,
      location: cacheLocation,
    },
  },
  infrastructureLogging: { level: 'none' },
  plugins: [
    definePlugin({
      apply(compiler) {
        const generation = compilerIndex++;
        const warnings: string[] = [];

        compiler.hooks.infrastructureLog.tap(
          'CacheRecoveryTest',
          (name, type, args) => {
            if (name === 'rspack.cache' && type === 'warn') {
              warnings.push(String(args[0]));
            }
          },
        );

        compiler.cache.hooks.shutdown.tap('CacheRecoveryTest', () => {
          if (generation === 0) {
            expect(warnings).toEqual([]);
            expect(fs.existsSync(legacyEntry)).toBe(true);
          } else if (generation === 1) {
            expect(warnings).toHaveLength(1);
            expect(warnings[0]).toMatchInlineSnapshot(`
              Resetting persistent cache because the existing cache database could not be opened: Open cache database from <TEST_ROOT>/js/temp/cache/cacheCases/storage/recovery/src/cache/development failed
                Caused by:
                  - Loading persistence directory failed
                  - Unexpected file in persistence directory: "<TEST_ROOT>/js/temp/cache/cacheCases/storage/recovery/src/cache/development/rspack_v_0123456789abcdef"
            `);
            expect(fs.existsSync(legacyEntry)).toBe(false);
            expect(fs.existsSync(path.join(cacheDir, '_stale'))).toBe(false);
            fs.writeFileSync(path.join(cacheLocation, '.DS_Store'), 'mac');
            fs.writeFileSync(
              path.join(cacheLocation, '._00000001.sst'),
              'apple',
            );
          } else if (generation === 2) {
            expect(warnings).toEqual([]);
            fs.writeFileSync(
              path.join(cacheLocation, 'CURRENT'),
              Buffer.from([0, 0, 0, 1]),
            );
          } else if (generation === 3) {
            expect(warnings).toHaveLength(1);
            expect(warnings[0]).toMatchInlineSnapshot(`
              Resetting persistent cache because the existing cache database could not be opened: Open cache database from <TEST_ROOT>/js/temp/cache/cacheCases/storage/recovery/src/cache/development failed
                Caused by:
                  - Loading persistence directory failed
                  - CURRENT file at <TEST_ROOT>/js/temp/cache/cacheCases/storage/recovery/src/cache/development/CURRENT is corrupt (4 bytes)
                  - expected value at line 1 column 1
            `);
            expect(fs.existsSync(path.join(cacheDir, '_stale'))).toBe(false);
            const sstFile = fs
              .readdirSync(cacheLocation)
              .find((name) => name.endsWith('.sst'));
            expect(sstFile).toBeDefined();
            fs.rmSync(path.join(cacheLocation, sstFile!));
          } else if (generation === 4) {
            expect(warnings).toHaveLength(1);
            expect(warnings[0].replace(/\d{8}\.(sst|meta)/g, '<SEQ>.$1'))
              .toMatchInlineSnapshot(`
              Resetting persistent cache because the existing cache database could not be opened: Open cache database from <TEST_ROOT>/js/temp/cache/cacheCases/storage/recovery/src/cache/development failed
                Caused by:
                  - Loading persistence directory failed
                  - <SEQ>.sst referenced from <SEQ>.meta is missing in <TEST_ROOT>/js/temp/cache/cacheCases/storage/recovery/src/cache/development
            `);
            expect(fs.existsSync(path.join(cacheDir, '_stale'))).toBe(false);
          }
        });

        compiler.hooks.done.tap('CacheRecoveryTest', () => {
          if (generation !== 5) return;
          expect(warnings).toEqual([]);
        });
      },
    }),
  ],
});
