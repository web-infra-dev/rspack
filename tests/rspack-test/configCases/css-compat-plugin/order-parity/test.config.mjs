export default {
  findBundle(i) {
    if (i === 0) return ['extract/main.js'];
    if (i === 1) return ['compat-ignore/main.js'];
    return ['compat-warn/main.js'];
  },
};
