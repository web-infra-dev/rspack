const GATE_SYMBOL = Symbol.for("rspack.test.pendingSideEffectFreeGate");

module.exports = function (source) {
	const cb = this.async();
	const gate = globalThis[GATE_SYMBOL];
	if (!gate) {
		return cb(null, source);
	}
	gate.barrelStarted.wait().then(() => cb(null, source), cb);
};
