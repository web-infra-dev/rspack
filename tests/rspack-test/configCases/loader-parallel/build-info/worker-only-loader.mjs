import assert from 'node:assert/strict';

export default function () {
  assert.equal(this.parallel, true);
  const { buildInfo } = this._module;
  assert.equal(buildInfo.fromBuildModule, 'hook');
  delete buildInfo.fromBuildModule;
  buildInfo.fromWorkerOnly = 'done';
  return `module.exports = ${this.parallel}`;
}
