import path from 'node:path';
import { createFsFromVolume, Volume } from 'memfs';

let writes;

/** @type {import('@rspack/test-tools').TErrorCaseConfig} */
export default {
  description:
    'should report ENOENT from a write when the output directory exists',
  options(context) {
    return {
      context: path.join(import.meta.dirname, 'emit-assets-directory-recovery'),
      entry: './index.js',
      output: {
        path: context.getDist(),
        filename: 'main.js',
        compareBeforeEmit: false,
      },
    };
  },
  compiler(_context, compiler) {
    const outputFileSystem = createFsFromVolume(new Volume());
    const writeFile = outputFileSystem.writeFile.bind(outputFileSystem);
    writes = 0;
    outputFileSystem.writeFile = (filename, content, callback) => {
      writes += 1;
      if (writes === 1) {
        expect(
          outputFileSystem.statSync(path.dirname(filename)).isDirectory(),
        ).toBe(true);
        const error = Object.assign(new Error('output write failed'), {
          code: 'ENOENT',
        });
        process.nextTick(() => callback(error));
        return;
      }
      writeFile(filename, content, callback);
    };
    compiler.outputFileSystem = outputFileSystem;
  },
  check({ errors }) {
    expect(errors).toHaveLength(1);
    expect(errors[0]).toBeInstanceOf(Error);
    expect(errors[0].message).toContain('output write failed');
    expect(writes).toBe(1);
  },
};
