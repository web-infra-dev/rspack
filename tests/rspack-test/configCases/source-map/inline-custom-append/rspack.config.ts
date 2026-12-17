import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig(
  [
    '\n//# sourceMappingURL=[url]\n// 重复 [url] 末尾',
    '\n// custom comment without a URL',
  ].map((append) => ({
    devtool: false,
    plugins: [new rspack.SourceMapDevToolPlugin({ append })],
  })),
);
