const assert = require('node:assert/strict');
const { SourceMap } = require('node:module');
module.exports = function (source, map) {
  const lines = source.split('\n');
  const line = lines.findIndex((text) => text.includes('"ORIGINAL_TOKEN"'));
  assert.ok(line >= 0);
  const traced = new SourceMap(map).findEntry(
    line,
    lines[line].indexOf('"ORIGINAL_TOKEN"'),
  );
  assert.equal(traced.originalSource, 'original.tsx');
  assert.equal(traced.originalLine, 1);
  this.callback(null, source, map);
};
