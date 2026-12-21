module.exports = {
  findBundle(_index, options) {
    if (options.name.endsWith('-provider')) return [];
    return `./${options.output.uniqueName}.js`;
  },
};
