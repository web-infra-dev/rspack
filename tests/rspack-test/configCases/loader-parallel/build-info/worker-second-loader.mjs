import assert from 'node:assert/strict';

export default function () {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.fromBuildModule, 'hook');
	assert.deepEqual(buildInfo.trail, ['worker-1']);
	assert.equal(buildInfo.viaSavedRef, 'main');
	buildInfo.trail = [...buildInfo.trail, 'worker-2'];
	return `module.exports = ${this.parallel}`;
}
