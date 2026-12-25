export default {
  findBundle(index) {
    return index === 0
      ? ['shared.js', 'a.js', 'b.js']
      : ['local-a.js', 'local-b.js'];
  },
};
