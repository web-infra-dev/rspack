const assert = require('node:assert/strict');

module.exports = function (source) {
  const { sourceMap, simpleSourceMap, emitAuxiliaryAsset } = this.getOptions();
  assert.equal(this.sourceMap, sourceMap, this.resourcePath);
  if (emitAuxiliaryAsset) {
    assert.equal(this._module.useSimpleSourceMap, simpleSourceMap);
    const map = {
      version: 3,
      file: 'loader-output.txt',
      sources: [this.resourcePath],
      names: [],
      mappings: 'AAAA',
    };
    this.emitFile(
      'loader-output.txt?name=.js',
      'loader output',
      this.resourcePath,
    );
    this.emitFile('loader-map-object.txt', 'loader output', map);
    this.emitFile('loader-map-json.txt', 'loader output', `  ${JSON.stringify(map)}`);
  }
  return source;
};
