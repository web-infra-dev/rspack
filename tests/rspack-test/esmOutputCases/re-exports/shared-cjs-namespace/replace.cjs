exports.value = 1;
exports.replace = (next = { value: 2 }) => {
  module.exports = next;
};
