const { isMainThread } = require('node:worker_threads');

module.exports = {
  constant: 1,
  echo: (value) => value,
  fail: () => {
    throw Object.assign(new RangeError('out of range'), {
      code: 'E_RANGE',
      uncloneable: () => {},
    });
  },
  exit: () => {
    if (!isMainThread) process.exit(3);
    return 'main thread';
  },
};
