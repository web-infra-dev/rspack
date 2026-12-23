const { setTimeout } = require('node:timers/promises');
const { threadId } = require('node:worker_threads');

module.exports = {
  wait: async () => {
    await setTimeout(50);
    return threadId;
  },
};
