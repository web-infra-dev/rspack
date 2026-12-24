import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const regular = path.join(import.meta.dirname, 'src/node_modules');
const special = path.join(import.meta.dirname, 'special/node_modules');
let firstBuild = true;

export default defineConfig({
  mode: 'development',
  incremental: false,
  snapshot: { module: { hash: true } },
  experiments: { useInputFileSystem: [/[\\/]special[\\/]node_modules$/] },
  plugins: [
    definePlugin((compiler) => {
      if (firstBuild) {
        firstBuild = false;
        fs.writeFileSync(regular, '');
        // Model a FIFO without blocking the test or requiring a Unix host.
        const stats = fs.statSync(regular);
        stats.isFile = () => false;
        const stat = (
          _path: string,
          callback: (err: null, info: fs.Stats) => void,
        ) => callback(null, stats);
        compiler.inputFileSystem = Object.assign({}, fs, {
          stat,
          lstat: stat,
          readFile() {
            throw new Error('Unexpected read of a FIFO');
          },
        });
      } else {
        fs.unlinkSync(regular);
        for (const candidate of [regular, special]) {
          fs.mkdirSync(candidate);
          fs.writeFileSync(
            path.join(candidate, 'pkg.js'),
            "export default 'inner';",
          );
        }
      }
    }),
  ],
});
