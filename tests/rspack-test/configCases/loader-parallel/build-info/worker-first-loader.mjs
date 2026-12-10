import assert from 'node:assert/strict';

export default function (content) {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.fromBuildModule, 'hook');
	buildInfo.trail = ['worker-1'];
	return content;
}
