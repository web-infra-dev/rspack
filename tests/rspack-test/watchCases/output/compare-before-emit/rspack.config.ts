import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';

export default defineConfig(
  [{}, { compareBeforeEmit: false }].map((output, index) => {
    const filename = 'bundle' + index + '.js';
    return {
      incremental: false,
      output: { filename, ...output },
      plugins: [
        definePlugin((compiler) => {
          let initial: { content: string; mtime: number };
          compiler.hooks.thisCompilation.tap(
            'CompareBeforeEmit',
            (compilation) => {
              compilation.fileDependencies.add(
                path.join(compiler.context, 'trigger.txt'),
              );
            },
          );
          compiler.hooks.done.tap('CompareBeforeEmit', () => {
            const file = path.join(compiler.outputPath, filename);
            const content = fs.readFileSync(file, 'utf8');
            const mtime = fs.statSync(file).mtimeMs;
            if (!initial) {
              initial = { content, mtime };
              return;
            }
            expect(content).toBe(initial.content);
            if (output.compareBeforeEmit === false)
              expect(mtime).not.toBe(initial.mtime);
            else expect(mtime).toBe(initial.mtime);
          });
        }),
      ],
    };
  }),
);
