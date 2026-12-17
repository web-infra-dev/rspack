const GATE_SYMBOL = Symbol.for("rspack.test.importModuleLateReexportGate");

module.exports = function (source) {
	const cb = this.async();
	const gates = globalThis[GATE_SYMBOL];
	const gate = gates && gates[this.getOptions().gate];
	if (!gate) {
		return cb(null, source);
	}
	gate.wait().then(() => cb(null, source), cb);
};
