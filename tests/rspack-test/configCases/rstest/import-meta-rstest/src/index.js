const path = require('path');

const calls = [];
const entryApi = { source: 'entry' };

globalThis['@rstest/core/import-meta'] = (filename) => {
  calls.push(filename);
  return path.basename(filename) === 'index.js' ? entryApi : undefined;
};

const direct = import.meta.rstest;
const optional = import.meta.rstest?.source;
const property = import.meta.rstest.source;
const { rstest: destructured } = import.meta;
const { rstest: { source: destructuredSource } = {} } = import.meta;
const type = typeof import.meta.rstest;
let branch = false;
if (import.meta.rstest) {
  branch = true;
}

module.exports = {
  branch,
  calls,
  destructured,
  destructuredSource,
  direct,
  imported: require('./imported'),
  optional,
  property,
  type,
};
