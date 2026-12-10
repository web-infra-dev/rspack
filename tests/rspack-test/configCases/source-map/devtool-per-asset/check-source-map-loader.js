const assert = require('node:assert/strict');

module.exports = function (source) {
  const { sourceMap, simpleSourceMap } = this.getOptions();
  assert.equal(this.sourceMap, sourceMap, this.resourcePath);
  if (simpleSourceMap !== undefined) {
    assert.equal(this._module.useSimpleSourceMap, simpleSourceMap);
  }
  return source;
};
