import assert from 'node:assert/strict';

export default function (content) {
  assert.equal(this.parallel, true);
  assert.equal(this._module.buildInfo.cloneable, 'ok');
  assert.equal(this._module.buildInfo.onDone, undefined);
  assert.equal('onDone' in this._module.buildInfo, false);
  return content;
}
