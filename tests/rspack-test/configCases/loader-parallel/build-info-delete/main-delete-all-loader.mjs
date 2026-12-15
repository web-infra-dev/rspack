import assert from "node:assert/strict";

export default function (content) {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.onlyKey, "worker-seeded");
	delete buildInfo.onlyKey;
	return content;
};