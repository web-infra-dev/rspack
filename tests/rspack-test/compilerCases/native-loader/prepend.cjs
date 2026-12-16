module.exports = function (source) {
  this.callback(null, '\n' + source, {
    version: 3,
    sources: [this.getOptions().original ?? 'original.tsx'],
    names: [],
    sourcesContent: [source],
    mappings: ';AAAA' + ';AACA'.repeat(source.split('\n').length - 1),
  });
};
