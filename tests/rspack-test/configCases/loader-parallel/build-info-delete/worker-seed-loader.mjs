import assert from 'node:assert/strict';

export default function (content) {
  assert.equal(this.parallel, true);
  const { buildInfo } = this._module;
  buildInfo.dropOnMain = 'from-worker';
  buildInfo.keep = 'kept';
  return content;
}
