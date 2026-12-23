const { setTimeout } = require('node:timers/promises');
const { isMainThread, threadId } = require('node:worker_threads');

module.exports = {
  info: () => ({ isMainThread, threadId }),
  wait: async (ms) => {
    await setTimeout(ms);
    return threadId;
  },
  byteLength: (buffer) => buffer.byteLength,
  version() {
    return this.webpack.rspackVersion;
  },
};
