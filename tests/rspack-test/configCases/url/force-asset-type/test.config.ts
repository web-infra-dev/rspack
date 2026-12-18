export default {
  findBundle(i: number) {
    if (i === 1) return ['bundle1.mjs'];
    return ['bundle0.js'];
  },
};
