const { isMainThread } = require('node:worker_threads');

module.exports = {
  wait: async (value) => {
    await new Promise((resolve) => setTimeout(resolve, 5));
    return { isMainThread, value };
  },
};
