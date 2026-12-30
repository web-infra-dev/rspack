export default {
  findBundle(index) {
    if (index === 2) {
      return ['directive2.mjs'];
    }
    return ['main', 'jsonParse', 'array', 'javascript', 'conditional', 'loop'].map(
      name => `${name}${index}.mjs`,
    );
  },
};
