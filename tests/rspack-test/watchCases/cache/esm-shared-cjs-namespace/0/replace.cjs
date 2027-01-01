module.exports = () => {
  require.cache[require.resolve("./lib.cjs?side")].exports = { x: 2 };
  require.cache[require.resolve("./lib.cjs?direct")].exports = { x: 2 };
};
