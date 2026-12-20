let reads = 0;
module.exports = {
  __esModule: true,
  get default() {
    reads++;
    return { get reads() { return reads; } };
  },
};
