const GATE_SYMBOL = Symbol.for("rspack.test.pendingSideEffectFreeGate");

module.exports = function (source) {
	const cb = this.async();
	const gate = globalThis[GATE_SYMBOL];
	if (!gate) {
		return cb(null, source);
	}
	Promise.race([
		gate.secondImporterAdded,
		new Promise((resolve) => setTimeout(resolve, 1000)),
	]).then(() => cb(null, source));
};
