module.exports = function (source) {
  this.cacheable(false);
  return this.drop ? 'export default "removed";' : source;
};
