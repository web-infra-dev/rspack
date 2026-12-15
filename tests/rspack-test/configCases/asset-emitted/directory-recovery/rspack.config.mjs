import path from 'node:path';
import { createFsFromVolume, Volume } from 'memfs';
import { sources } from '@rspack/core';

export default {
  entry: '../../../fixtures/a.js',
  output: { filename: 'main.js', compareBeforeEmit: false },
  plugins: [
    (compiler) => {
      const outputFileSystem = createFsFromVolume(new Volume());
      const output = compiler.options.output.path;
      const nested = path.join(output, 'nested');
      const archived = path.join(output, 'archived');
      const files = ['first.txt', 'second.txt'];
      outputFileSystem.mkdirSync(output, { recursive: true });

      let signalDirectoryMoved;
      const directoryMoved = new Promise((resolve) => {
        signalDirectoryMoved = resolve;
      });
      const mkdir = outputFileSystem.mkdir.bind(outputFileSystem);
      const mkdirCalls = [];
      let nestedMkdirStarted = false;
      outputFileSystem.mkdir = (directory, callback) => {
        mkdirCalls.push(directory);
        if (directory !== nested) {
          mkdir(directory, callback);
          return;
        }
        if (nestedMkdirStarted) {
          directoryMoved.then(() => mkdir(directory, callback));
          return;
        }
        nestedMkdirStarted = true;
        // Give both asset tasks time to reach directory preparation.
        setTimeout(() => mkdir(directory, callback), 50);
      };

      const writeFile = outputFileSystem.writeFile.bind(outputFileSystem);
      let writeStarted = false;
      outputFileSystem.writeFile = (filename, content, callback) => {
        if (writeStarted) {
          directoryMoved.then(() => writeFile(filename, content, callback));
          return;
        }
        writeStarted = true;
        writeFile(filename, content, callback);
      };
      compiler.outputFileSystem = outputFileSystem;

      compiler.hooks.thisCompilation.tap(
        'MoveOutputDirectory',
        (compilation) => {
          compilation.hooks.processAssets.tap('MoveOutputDirectory', () => {
            compilation.deleteAsset('main.js');
            for (const file of files) {
              compilation.emitAsset(
                `nested/${file}`,
                new sources.RawSource(file),
              );
            }
          });
        },
      );

      let moved = false;
      compiler.hooks.assetEmitted.tap('MoveOutputDirectory', () => {
        if (moved) return;
        outputFileSystem.renameSync(nested, archived);
        moved = true;
        signalDirectoryMoved();
      });

      compiler.hooks.afterEmit.tap('MoveOutputDirectory', () => {
        expect(mkdirCalls).toEqual([output, nested, nested]);
        const archivedFiles = outputFileSystem.readdirSync(archived);
        const remainingFiles = outputFileSystem.readdirSync(nested);
        expect(archivedFiles).toHaveLength(1);
        expect(remainingFiles).toHaveLength(1);
        expect([...archivedFiles, ...remainingFiles].sort()).toEqual(files);
      });
    },
  ],
};
