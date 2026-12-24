import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const regular = path.join(import.meta.dirname, 'src/node_modules');
const special = path.join(import.meta.dirname, 'special/node_modules');
const custom = path.join(import.meta.dirname, 'src/vendor');
let build = 0;

export default defineConfig({
  mode: 'development',
  incremental: false,
  snapshot: { module: { hash: true } },
  experiments: {
    useInputFileSystem: [/[\\/](?:src|special)[\\/](?:node_modules|vendor)$/],
  },
  plugins: [
    definePlugin((compiler) => {
      if (build++ < 2) {
        // Changing the contents alone should reuse all cached modules.
        fs.writeFileSync(regular, String(build));
        fs.writeFileSync(custom, String(build));
        // Model a FIFO without blocking the test or requiring a Unix host.
        const fifo = fs.statSync(regular);
        fifo.isFile = () => false;
        const stat = (
          filePath: string,
          callback: (err: NodeJS.ErrnoException | null, info: fs.Stats) => void,
        ) => {
          if (filePath === special) return callback(null, fifo);
          fs.stat(filePath, callback);
        };
        compiler.inputFileSystem = Object.assign({}, fs, {
          stat,
          lstat: stat,
          readFile() {
            throw new Error(
              'A module directory probe must not read file contents',
            );
          },
        });
      } else {
        fs.unlinkSync(regular);
        fs.unlinkSync(custom);
        for (const candidate of [regular, special, custom]) {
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
