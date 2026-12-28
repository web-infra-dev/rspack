module.exports = function preLoader(source) {
  return source.replace('__PRE__', 'pre');
};
