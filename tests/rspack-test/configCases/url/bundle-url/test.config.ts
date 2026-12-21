export default {
  findBundle(i: number) {
    if (i === 0) return ['default/main.js'];
    if (i === 1) return ['relative/main.js'];
    return ['static/main.mjs'];
  },
};
