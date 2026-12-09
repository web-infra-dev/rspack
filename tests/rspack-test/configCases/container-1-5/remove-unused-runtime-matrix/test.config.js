module.exports = {
  findBundle(i, options) {
    const name = options.name;
    if (name.startsWith('web-')) {
      const entry = name.endsWith('-local') ? 'local' : 'remote';
      return [
        `${name}/runtime~${entry}.js`,
        `${name}/common.js`,
        `${name}/${entry}.js`,
      ];
    }
    return [`${name}/local.js`, `${name}/remote.js`];
  },
};
