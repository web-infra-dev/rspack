import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const cacheDir = path.join(import.meta.dirname, 'cache');
const cacheLocation = path.join(cacheDir, 'development');

fs.mkdirSync(cacheLocation, { recursive: true });
fs.mkdirSync(path.join(cacheDir, '_locks'));
fs.writeFileSync(path.join(cacheDir, '_locks', 'development'), '');
fs.writeFileSync(path.join(cacheLocation, 'CURRENT'), 'corrupt');

export default defineConfig({
  cache: {
    type: 'persistent',
    readonly: true,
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
        const warnings: string[] = [];

        compiler.hooks.infrastructureLog.tap(
          'ReadonlyOpenFailureTest',
          (name, type, args) => {
            if (name === 'rspack.cache' && type === 'warn') {
              warnings.push(String(args[0]));
            }
          },
        );

        compiler.hooks.done.tap('ReadonlyOpenFailureTest', () => {
          expect(warnings).toHaveLength(1);
          expect(warnings[0]).toMatchInlineSnapshot(`
            Filesystem cache unavailable for this session: Open cache database from <TEST_ROOT>/js/temp/cache/cacheCases/storage/readonly-open-failure/src/cache/development failed
              Caused by:
                - Loading persistence directory failed
                - CURRENT file at <TEST_ROOT>/js/temp/cache/cacheCases/storage/readonly-open-failure/src/cache/development/CURRENT is corrupt (7 bytes)
                - expected value at line 1 column 1
          `);
          expect(
            fs.readFileSync(path.join(cacheLocation, 'CURRENT'), 'utf8'),
          ).toBe('corrupt');
          expect(fs.existsSync(path.join(cacheDir, '_stale'))).toBe(false);
        });
      },
    }),
  ],
});
