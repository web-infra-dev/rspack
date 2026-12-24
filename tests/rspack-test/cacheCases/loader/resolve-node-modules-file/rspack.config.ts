import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

const candidate = path.join(import.meta.dirname, 'src/node_modules');
let firstBuild = true;

export default defineConfig({
  mode: 'development',
  incremental: false,
  snapshot: { module: { hash: true } },
  plugins: [
    definePlugin(() => {
      if (firstBuild) {
        fs.writeFileSync(candidate, '');
        firstBuild = false;
      } else {
        fs.unlinkSync(candidate);
        fs.mkdirSync(candidate);
        fs.writeFileSync(
          path.join(candidate, 'pkg.js'),
          "export default 'inner';",
        );
      }
    }),
  ],
});
