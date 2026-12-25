import { readdirSync } from 'node:fs';

/** @type {import('@rspack/test-tools').TConfigCaseConfig} */
export default {
  findBundle(_i, options) {
    const prefix = `${options.name}-`;
    const mainFile = `${prefix}main.js`;
    if (options.name.includes('async')) {
      return [mainFile];
    }
    const files = readdirSync(options.output.path)
      .filter((file) => file.startsWith(prefix) && file.endsWith('.js'))
      .sort();
    const rest = files.filter((file) => file !== mainFile);
    return files.includes(mainFile) ? [...rest, mainFile] : rest;
  },
};
