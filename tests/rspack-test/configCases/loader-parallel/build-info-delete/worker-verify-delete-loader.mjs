import assert from 'node:assert/strict';

export default function () {
  assert.equal(this.parallel, true);
  const { buildInfo } = this._module;
  assert.equal(Object.hasOwn(buildInfo, 'dropOnMain'), false);
  assert.equal(buildInfo.keep, 'kept');
  assert.equal(buildInfo.addedOnMain, 'yes');
  buildInfo.verified = true;
  return `module.exports = ${this.parallel}`;
}
