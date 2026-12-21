import { statSync } from 'node:fs';
import { join } from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig({
  output: {
    filename: '[name].[contenthash].js',
    compareBeforeEmit: false,
  },
  plugins: [
    definePlugin(function plugin(compiler) {
      const timestamps = { atime: 1_600_000_000_000, mtime: 1_500_000_000_000 };
      compiler.hooks.compilation.tap('test', (compilation) => {
        compilation.hooks.processAssets.tap(
          {
            name: 'test',
            stage: compiler.rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
          },
          (assets) => {
            Object.entries(assets).forEach(([filename, asset]) => {
              const newContent = `// UPDATED\n${asset.source()}`;
              compilation.updateAsset(
                filename,
                new compiler.rspack.sources.RawSource(newContent),
                { minimized: true },
              );
            });
          },
        );
        compilation.hooks.processAssets.tap(
          {
            name: 'test',
            stage:
              compiler.rspack.Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_HASH,
          },
          () => {
            compilation.getAssets().forEach(({ info }) => {
              expect(info.contenthash?.length).toBeGreaterThan(0);
            });

            const name = 'file.txt';
            const source = new compiler.rspack.sources.RawSource('data');
            compilation.emitAsset(name, source);
            compilation.updateAsset(name, source, { mode: 0o600, timestamps });
            compilation.updateAsset(name, source, { mode: 0o640 });
            compilation.updateAsset(name, source, (info) => {
              expect(info.mode).toBe(0o640);
              expect(info.timestamps).toEqual(timestamps);
              return { mode: 0o751 };
            });
            expect(compilation.getAsset(name)!.info.timestamps).toBeUndefined();
            compilation.updateAsset(name, source, { timestamps });
          },
        );
      });
      compiler.hooks.afterEmit.tap('test', () => {
        const stat = statSync(join(compiler.outputPath, 'file.txt'));
        if (process.platform !== 'win32' && !process.env.WASM) {
          expect(stat.mode & 0o777).toBe(0o751);
        }
        expect(stat.atimeMs).toBe(timestamps.atime);
        expect(stat.mtimeMs).toBe(timestamps.mtime);
      });
    }),
  ],
});
