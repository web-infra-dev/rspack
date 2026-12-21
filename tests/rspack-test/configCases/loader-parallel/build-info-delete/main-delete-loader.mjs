import assert from 'node:assert/strict';

export default function (content) {
  const { buildInfo } = this._module;
  assert.equal(buildInfo.dropOnMain, 'from-worker');
  delete buildInfo.dropOnMain;
  buildInfo.addedOnMain = 'yes';
  return content;
}
