const { setTimeout } = require('node:timers/promises');

module.exports = {
  add: (a, b) => a + b,
  wait: (ms) => setTimeout(ms, 'done'),
};
