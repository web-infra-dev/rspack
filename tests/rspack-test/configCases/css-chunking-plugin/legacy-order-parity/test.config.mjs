export default {
  findBundle(i) {
    if (i === 0) return ['extract/main.js'];
    if (i === 1) return ['legacy-ignore/main.js'];
    return ['legacy-warn/main.js'];
  },
};
