const { isMainThread } = require('node:worker_threads');

module.exports = {
  isMainThread: () => isMainThread,
  echo: (value) => value,
  fail: async (error) => {
    throw error;
  },
};
