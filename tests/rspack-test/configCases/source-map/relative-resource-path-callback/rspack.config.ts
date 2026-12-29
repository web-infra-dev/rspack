import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

const devtools = [
  'source-map',
  'inline-source-map',
  'eval',
  'eval-source-map',
] as const;

export default defineConfig(
  devtools.map((devtool): Configuration => {
    const paths = new Map<string, string | undefined>();
    let fallback: [string, string | undefined] | undefined;

    return {
      mode: 'development',
      devtool,
      output: {
        sourceMapFilename: 'maps/[file].map',
        devtoolModuleFilenameTemplate(info) {
          paths.set(info.absoluteResourcePath, info.relativeResourcePath);
          // Both index.js files share a name to exercise the fallback.
          return path.basename(info.absoluteResourcePath);
        },
        devtoolFallbackModuleFilenameTemplate(info) {
          fallback = [info.absoluteResourcePath, info.relativeResourcePath];
          return info.relativeResourcePath ?? info.resourcePath;
        },
      },
      plugins: [
        definePlugin((compiler) => {
          compiler.hooks.afterEmit.tap('CheckRelativePaths', () => {
            const base =
              devtool === 'source-map'
                ? path.join(compiler.outputPath, 'maps')
                : compiler.outputPath;
            for (const file of ['index.js', 'nested/index.js']) {
              const absolute = path.join(import.meta.dirname, file);
              const key = absolute.replaceAll(path.sep, '/');
              expect(paths.has(key)).toBe(true);
              if (devtool.startsWith('eval')) {
                expect(paths.get(key)).toBeUndefined();
              } else {
                expect(paths.get(key)).toBe(
                  path.relative(base, absolute).replaceAll(path.sep, '/'),
                );
              }
            }
            if (!devtool.startsWith('eval')) {
              expect([...paths]).toContainEqual(fallback);
            }
          });
        }),
      ],
    };
  }),
);
