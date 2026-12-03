export default {
  findBundle(i) {
    if (i === 0) return ['default-split/main.js'];
    if (i === 1) return ['named-extract/main.js'];
    return ['named-compat/main.js'];
  },
};
