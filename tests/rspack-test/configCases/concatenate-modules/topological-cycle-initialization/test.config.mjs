export default {
  findBundle(index) {
    return [
      ['shared-common.js', 'shared-a.js', 'shared-b.js'],
      ['copy-a.js', 'copy-b.js'],
      ['multi-a.js', 'multi-b.js', 'multi-c.js'],
      ['internal-a.js', 'internal-b.js'],
      ['both-a.js', 'both-b.js', 'both-c.js'],
      ['nested.js'],
    ][index];
  },
};
