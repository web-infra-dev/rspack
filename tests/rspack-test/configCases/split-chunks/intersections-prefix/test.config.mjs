export default {
  findBundle: (index) => [0, 1, 2, 3].map((i) => `a${i}-${index + 1}.js`),
};
