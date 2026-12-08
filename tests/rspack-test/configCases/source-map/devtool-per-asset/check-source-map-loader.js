const assert = require('node:assert/strict');

module.exports = function (source) {
  const { sourceMap, emitAuxiliaryAsset } = this.getOptions();
  assert.equal(this.sourceMap, sourceMap, this.resourcePath);
  if (emitAuxiliaryAsset) {
    const map = {
      version: 3,
      sources: [this.resourcePath],
      names: [],
      mappings: 'AAAA',
    };
    this.emitFile(
      'loader-output.txt?name=.js',
      'loader output',
      this.sourceMap ? JSON.stringify(map) : this.resourcePath,
    );
  }
  return source;
};
