module.exports = function myLoader(source) {
  return source.replace('__MARKER__', 'transformed');
};
