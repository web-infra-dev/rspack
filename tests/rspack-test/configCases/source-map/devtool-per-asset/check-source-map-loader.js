const assert = require('node:assert/strict');

module.exports = function (source) {
  assert.equal(this.sourceMap, this.getOptions().sourceMap, this.resourcePath);
  return source;
};
