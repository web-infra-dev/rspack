import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true].flatMap((concatenateModules) =>
    [false, true].map((minimize) => ({
      module: { parser: { javascript: { createRequire: true } } },
      optimization: { concatenateModules, minimize, inlineExports: true },
    })),
  ),
);
