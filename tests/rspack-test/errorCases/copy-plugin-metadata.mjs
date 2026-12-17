import fs from 'node:fs';
import { CopyRspackPlugin } from '@rspack/core';

/** @type {import('@rspack/test-tools').TErrorCaseConfig[]} */
export default ['EIO', 'EACCES', 'ENOENT', 'ENOTDIR'].map((code) => {
  const missing = code === 'ENOENT' || code === 'ENOTDIR';
  let copied;
  return {
    description: `should ${missing ? 'ignore' : 'report'} ${code} when reading copy metadata`,
    options() {
      return {
        entry: './file',
        experiments: { useInputFileSystem: [/abc\.html$/] },
        plugins: [
          new CopyRspackPlugin({
            patterns: [{ from: 'abc.html', preserveTimestamps: true }],
          }),
        ],
      };
    },
    compiler(_context, compiler) {
      // Let discovery succeed and fail the stat after the contents are read.
      let read = false;
      compiler.inputFileSystem = {
        ...fs,
        readFile(file, callback) {
          read = true;
          fs.readFile(file, callback);
        },
        stat(file, callback) {
          if (!read) return fs.stat(file, callback);
          callback(Object.assign(new Error(`${code}: stat failed`), { code }));
        },
      };
      compiler.hooks.afterCompile.tap('CopyMetadata', (compilation) => {
        copied = compilation.getAsset('abc.html') !== undefined;
      });
    },
    check({ errors }) {
      expect(errors).toHaveLength(missing ? 0 : 1);
      if (!missing) {
        expect(errors[0].message).toContain('abc.html');
        expect(errors[0].message).toContain(`${code}: stat failed`);
      }
      expect(copied).toBe(missing);
    },
  };
});
