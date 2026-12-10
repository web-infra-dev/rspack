import assert from 'node:assert/strict';

export default function () {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.fromBuildModule, 'hook');
	buildInfo.trail = [...buildInfo.trail, "worker"];
	buildInfo.nested.items.push("worker");
	buildInfo.parallel = this.parallel;
	this.addBuildDependency("./build.txt");
	return `module.exports = ${this.parallel}`;
};
