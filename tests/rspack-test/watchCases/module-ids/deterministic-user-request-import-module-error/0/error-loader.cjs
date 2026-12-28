module.exports = function errorLoader(source) {
  this.emitError(new Error('oops'));
  return source;
};
