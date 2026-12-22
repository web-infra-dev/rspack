import assert from "node:assert/strict";

export default function () {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.cyclic.label, "main-loader-only");
	assert.equal(buildInfo.cyclic.self, buildInfo.cyclic);
	buildInfo.touchedByMainLoader = true;
	return 'module.exports = "main-loader-only";';
}
