const { isMainThread } = require('node:worker_threads');

module.exports = {
  isMainThread: () => isMainThread,
  add: (a, b) => a + b,
  multiply: async (a, b) => a * b,
  echo: (value) => value,
  isUndefined: (value) => value === undefined,
  fill(bytes) {
    const input = [...bytes];
    bytes.fill(0);
    return input;
  },
};
