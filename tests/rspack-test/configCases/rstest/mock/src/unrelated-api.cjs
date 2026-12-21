exports.requireActual = () => 'local';
exports.rs = exports.rstest = {
  requireActual: exports.requireActual,
  requireMock: () => 'local mock',
  resetModules() {
    throw new Error('local reset');
  },
};
exports.require = () => ({ rs: exports.rs });
