import { helper } from './nested/helper.js';

const directDir = import.meta.dirname;
const directFile = import.meta.filename;
const { dirname, filename } = import.meta;
const { dirname: renamedDir, filename: renamedFile, url } = import.meta;
const {
  dirname: defaultDir = 'fallback-dir',
  filename: defaultFile = 'fallback-file',
} = import.meta;

export const entry = {
  directDir,
  directFile,
  dirname,
  filename,
  renamedDir,
  renamedFile,
  url,
  defaultDir,
  defaultFile,
};

export { helper };
