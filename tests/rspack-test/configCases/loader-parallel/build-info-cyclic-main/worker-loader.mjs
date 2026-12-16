import assert from "node:assert/strict";

export default function () {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.fromBuildModule, "hook");
	buildInfo.parallel = this.parallel;
	return `module.exports = ${this.parallel};`;
}
