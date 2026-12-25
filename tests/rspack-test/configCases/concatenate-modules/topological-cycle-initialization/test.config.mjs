export default {
  findBundle(index) {
    return [
      ['shared-common.js', 'shared-a.js', 'shared-b.js'],
      ['copy-a.js', 'copy-b.js'],
      ['multi-a.js', 'multi-b.js', 'multi-c.js'],
      ['internal-a.js', 'internal-b.js'],
      ['both-a.js', 'both-b.js', 'both-c.js'],
      ['boundary-a.js', 'boundary-b.js'],
      ['local-a.js', 'local-b.js'],
      ['forward-a.js', 'forward-b.js'],
      ['nested-main.js'],
      ['overlap-a.js', 'overlap-other.js', 'overlap-b.js', 'overlap-c.js'],
      ['owners-a.js', 'owners-b.js', 'owners-c.js'],
      ['lazy-a.js', 'lazy-b.js'],
      ['deep-main.js'],
      ['alias-a.js', 'alias-b.js'],
      ['pair-common.js', 'pair-a.js', 'pair-b.js', 'pair-c.js'],
    ][index];
  },
};
