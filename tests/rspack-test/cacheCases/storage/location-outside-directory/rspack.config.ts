import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const cacheDir = path.join(import.meta.dirname, 'cache');
const externalLocation = path.join(import.meta.dirname, 'user-dir');

fs.mkdirSync(externalLocation, { recursive: true });
fs.writeFileSync(
  path.join(externalLocation, 'package.json'),
  '{"name":"keep"}',
);
fs.writeFileSync(path.join(externalLocation, 'CURRENT'), 'corrupt');

export default defineConfig({
  cache: {
    type: 'persistent',
    storage: {
      type: 'filesystem',
      directory: cacheDir,
      location: externalLocation,
    },
  },
  infrastructureLogging: { level: 'none' },
  plugins: [
    definePlugin({
      apply(compiler) {
        const warnings: string[] = [];

        compiler.hooks.infrastructureLog.tap(
          'LocationOutsideDirectoryTest',
          (name, type, args) => {
            if (name === 'rspack.cache' && type === 'warn') {
              warnings.push(String(args[0]));
            }
          },
        );

        compiler.cache.hooks.shutdown.tap(
          'LocationOutsideDirectoryTest',
          () => {
            expect(warnings).toHaveLength(1);
            expect(warnings[0]).toMatchInlineSnapshot(`
              Filesystem cache unavailable for this session: Failed to reset cache database: cache path <TEST_ROOT>/js/temp/cache/cacheCases/storage/location-outside-directory/src/user-dir is outside storage directory <TEST_ROOT>/js/temp/cache/cacheCases/storage/location-outside-directory/src/cache
                Caused by:
                  - Open cache database from <TEST_ROOT>/js/temp/cache/cacheCases/storage/location-outside-directory/src/user-dir failed
                  - Loading persistence directory failed
                  - CURRENT file at <TEST_ROOT>/js/temp/cache/cacheCases/storage/location-outside-directory/src/user-dir/CURRENT is corrupt (7 bytes)
                  - expected value at line 1 column 1
            `);
            expect(
              fs.readFileSync(
                path.join(externalLocation, 'package.json'),
                'utf8',
              ),
            ).toBe('{"name":"keep"}');
            expect(
              fs.readFileSync(path.join(externalLocation, 'CURRENT'), 'utf8'),
            ).toBe('corrupt');
          },
        );
      },
    }),
  ],
});
