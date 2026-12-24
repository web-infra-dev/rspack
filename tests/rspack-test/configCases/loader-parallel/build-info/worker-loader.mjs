import assert from 'node:assert/strict';

export default function () {
	const { buildInfo } = this._module;
	assert.equal(buildInfo.fromBuildModule, 'hook');
	const circular = { label: 'loop' };
	circular.self = circular;
	buildInfo.trail = [...buildInfo.trail, 'worker'];
	buildInfo.nested.items.push('worker');
	buildInfo.parallel = this.parallel;
	buildInfo.workerSet = new Set(['w1', 'w2']);
	buildInfo.workerMap = new Map([['k', 42]]);
	buildInfo.workerDate = new Date('2026-01-01T00:00:00.000Z');
	buildInfo.workerRegex = /foo/gi;
	buildInfo.workerBytes = new Uint8Array([1, 2, 3, 255]);
	buildInfo.workerBig = 9007199254740993n;
	buildInfo.workerCircular = circular;
	buildInfo.workerWithUndefined = { keep: 'yes', missing: undefined };
	buildInfo.workerLarge = { payload: 'w'.repeat(1024) };
	buildInfo.workerLargeNumber = 2 ** 53;
	buildInfo.workerExactFloat = 1.5777777777770001;
	buildInfo.workerLoneSurrogate = '😀'.slice(0, 1);
	this.addBuildDependency('./build.txt');
	return `module.exports = ${this.parallel}`;
}
