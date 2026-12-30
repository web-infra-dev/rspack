const { isMainThread } = require('node:worker_threads');

module.exports = async function () {
  await new Promise((resolve) => setTimeout(resolve, 10));
  return `module.exports = ${JSON.stringify({ isMainThread })}`;
};
