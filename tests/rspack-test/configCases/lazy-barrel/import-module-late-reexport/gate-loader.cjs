const GATE_SYMBOL = Symbol.for("rspack.test.importModuleLateReexportGate");

module.exports = function (source) {
  const cb = this.async();
  const gates = globalThis[GATE_SYMBOL];
  const g = this.getOptions().gate
  const gate = gates && gates[g];
  if (!gate) {
    return cb(new Error(`Missing gate "${g}"`));
  }
  gate.wait().then(() => cb(null, source), cb);
};
