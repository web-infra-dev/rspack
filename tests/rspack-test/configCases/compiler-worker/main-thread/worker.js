const { isMainThread } = require('node:worker_threads');

module.exports = {
  add: (a, b) => a + b,
  echo: (value) => value,
  isMainThread: () => isMainThread,
  ownsWebpack(webpack) {
    return this.webpack === webpack;
  },
};
