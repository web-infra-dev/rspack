module.exports = async function myLoader(source) {
  await this.importModule('./imported.js');
  return source.replace('__MARKER__', 'transformed');
};
