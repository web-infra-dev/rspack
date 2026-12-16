import type { Rsbuild } from 'rstack/lib';

const keepNames = { keep_fnames: true, keep_classnames: true };

export function createNodeMinifyConfig(
  reserved: string[] = [],
): Rsbuild.Minify {
  return {
    js: true,
    jsOptions: {
      minimizerOptions: {
        // Keep names and line breaks so stack traces point to readable code.
        mangle: { ...keepNames, reserved },
        minify: false,
        compress: {
          ...keepNames,
          // Compress top-level import.meta.url shims.
          toplevel: true,
          drop_debugger: false,
        },
        // Keep PURE annotations for consumers that bundle these packages.
        format: { comments: 'some', preserve_annotations: true },
      },
    },
  };
}
