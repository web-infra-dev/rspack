exports.requireActual = () => 'local';
exports.mock = () => 'local mock';
exports.hoisted = (fn) => fn();
exports.rs = exports.rstest = {
  requireActual: exports.requireActual,
  requireMock: () => 'local mock',
  resetModules() {
    throw new Error('local reset');
  },
};
exports.require = () => ({ rs: exports.rs });
