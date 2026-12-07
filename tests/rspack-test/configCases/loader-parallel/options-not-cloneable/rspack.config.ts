import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';

class CaptureUncloneableWarnPlugin {
  apply(compiler: Compiler) {
    const warnings: string[] = [];
    compiler.hooks.infrastructureLog.tap(
      'CaptureUncloneableWarnPlugin',
      (origin, type, args) => {
        if (
          (origin === 'rspack.RuleSet' ||
            origin === 'rspack.JsLoaderRspackPlugin') &&
          type === 'warn'
        ) {
          warnings.push(args.map(String).join(' '));
          return true;
        }
      },
    );
    compiler.hooks.done.tap('CaptureUncloneableWarnPlugin', () => {
      expect(
        warnings.some(
          (w) =>
            /cannot run with `parallel: true`[\s\S]*options\.nested\.transform/.test(
              w,
            ) && /`parallel`[\s\S]*`false`/.test(w),
        ),
      ).toBe(true);
      expect(
        warnings.some(
          (w) =>
            w.includes('options.loader.uncloneableFn') &&
            w.includes('omitted in parallel loader workers'),
        ),
      ).toBe(true);
    });
  }
}

export default defineConfig({
  context: import.meta.dirname,
  target: 'web',
  loader: {
    cloneableValue: 'ok',
    uncloneableFn: () => 'nope',
  },
  module: {
    rules: [
      {
        test: /lib\.js$/,
        oneOf: [
          {
            resourceQuery: /\?compiler-loader/,
            use: [
              {
                loader: './worker-loader.mjs',
                parallel: true,
                options: {},
              },
            ],
          },
          {
            use: [
              {
                loader: './loader.mjs',
                parallel: true,
                options: { nested: { transform: (v: string) => v } },
              },
            ],
          },
        ],
      },
    ],
  },
  plugins: [new CaptureUncloneableWarnPlugin()],
});
