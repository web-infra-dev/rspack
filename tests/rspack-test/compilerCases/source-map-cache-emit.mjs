import fs from 'node:fs';
import path from 'node:path';
import { rspack } from '@rspack/core';

let generation = 0;

export default {
  description: 'emits the current DevTool comments and map on a cache hit',
  options(context) {
    return {
      context: context.getSource(),
      entry: { main: './a.js', inline: './a.js' },
      mode: 'development',
      devtool: false,
      cache: { type: 'memory' },
      output: {
        path: context.getDist(),
        filename: '[name].[contenthash:8].js',
      },
      plugins: [
        new rspack.SourceMapDevToolPlugin({
          test: /^main\./,
          filename: '[file].map',
          append: () => `\n//# sourceMappingURL=[url]?build=${generation}`,
          moduleFilenameTemplate: ({ resourcePath }) =>
            `build-${generation}/${resourcePath}`,
        }),
        new rspack.SourceMapDevToolPlugin({ test: /^inline\./, noSources: true }),
        new rspack.SourceMapDevToolPlugin({ test: /^inline\./, noSources: true }),
      ],
    };
  },
  compiler(_context, compiler) {
    compiler.outputFileSystem = fs;
  },
  async build(_context, compiler) {
    for (generation = 0; generation < 2; generation++) {
      const stats = await new Promise((resolve, reject) =>
        compiler.run((error, stats) => (error ? reject(error) : resolve(stats))),
      );
      expect(stats.hasErrors()).toBe(false);
      const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
      expect(cacheInfo['|rspack.SourceMapDevToolPlugin']).toMatchObject({
        reused: generation === 0 ? 0 : 2,
      });
      const read = (file) =>
        fs.readFileSync(path.join(compiler.outputPath, file), 'utf8');
      const [js] = stats.compilation.entrypoints.get('main').getFiles();
      const [inline] = stats.compilation.entrypoints.get('inline').getFiles();
      const inlineCode = read(inline);
      expect(inlineCode.match(/sourceMappingURL=/g)).toHaveLength(1);
      expect(inlineCode).toContain('sourceMappingURL=data:application/json');
      expect(read(js)).toContain(
        `sourceMappingURL=${js}.map?build=${generation}`,
      );
      expect(JSON.parse(read(`${js}.map`)).sources).toContain(
        `build-${generation}/a.js`,
      );
    }
  },
};
