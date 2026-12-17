import path from 'node:path';
import { sources } from '@rspack/core';
import { createFsFromVolume, Volume } from 'memfs';

export default {
  incremental: false,
  optimization: { realContentHash: false },
  plugins: [
    (compiler) => {
      const output = compiler.options.output.path;
      const fs = createFsFromVolume(new Volume());
      const immutablePath = path.join(output, 'immutable-abcd.txt');
      const queryPath = path.join(output, 'query.txt');
      fs.mkdirSync(output, { recursive: true });
      fs.writeFileSync(immutablePath, 'old');
      fs.writeFileSync(queryPath, 'old');
      const readFile = fs.readFile.bind(fs);
      const reads = [];
      fs.readFile = (file, ...args) => {
        reads.push(file);
        return readFile(file, ...args);
      };
      compiler.outputFileSystem = fs;

      const immutableName = 'immutable-abcd.txt?other';
      const queryName = 'query.txt?abcd';
      compiler.hooks.thisCompilation.tap('CompareBeforeEmit', (compilation) => {
        compilation.hooks.processAssets.tap('CompareBeforeEmit', () => {
          const source = new sources.RawSource('new');
          const info = { immutable: true, contenthash: 'abcd' };
          compilation.emitAsset(immutableName, source, info);
          compilation.emitAsset(queryName, source, info);
        });
      });
      const emitted = new Map();
      compiler.hooks.assetEmitted.tap('CompareBeforeEmit', (name, info) => {
        emitted.set(name, info.content.toString());
      });
      compiler.hooks.done.tap('CompareBeforeEmit', () => {
        // Only a hash in the filename can skip the read, not one in the query.
        expect(reads).toEqual([queryPath]);
        expect(fs.readFileSync(immutablePath, 'utf8')).toBe('old');
        expect(fs.readFileSync(queryPath, 'utf8')).toBe('new');
        expect(emitted.get(immutableName)).toBe('new');
        expect(emitted.get(queryName)).toBe('new');
      });
    },
  ],
};
